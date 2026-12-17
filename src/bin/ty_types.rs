//! ty の型を構造のまま JSON に出す（設計は docs/design.md の 10）。ファイルごとの関数・クラス・式の型を、ty の型の
//! enum の構造で書く。表示用の字（hover の文字列）は使わない。

use std::cell::RefCell;
use std::collections::{BTreeMap, HashSet};
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{Context, Result, bail};
use ruff_db::files::File;
use ruff_db::parsed::parsed_module;
use ruff_db::source::line_index;
use ruff_python_ast::visitor::source_order::{SourceOrderVisitor, walk_body, walk_expr};
use ruff_python_ast::{Expr, ExprCall, Stmt, StmtFunctionDef};
use ruff_text_size::Ranged;
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Map, Value, json};
use ty_module_resolver::{Module, ModuleName, file_to_module, resolve_module_confident};
use ty_project::{Db as _, ProjectDatabase, SemanticDb as _};
use ty_python_core::definition::{Definition, DefinitionKind};
use ty_python_core::program_file::ProgramFile;
use ty_python_core::scope::{NodeWithScopeKind, ScopeId};
use ty_python_core::semantic_index;
use ty_python_core::{global_scope, place_table};
use ty_python_semantic::types::KnownClass;
use ty_python_semantic::types::{
    CallableType, ClassLiteral, ClassType, DynamicType, FunctionType, InferenceFlags, LiteralValueType,
    LiteralValueTypeKind, MemberLookupPolicy, NominalInstanceType, Parameter, ParameterKind, ParametersKind,
    ProtocolInstanceType, Signature, SubclassOfInner, Type, TypeAliasType, binding_type, infer_definition_types,
};
use ty_python_semantic::{
    HasDefinition, HasType, ImportAliasResolution, ResolvedDefinition, SemanticModel, definitions_for_imported_symbol,
    map_stub_definition, resolved_call_signature,
};

use ty_mccabe::project;

const USAGE: &str = "\
使い方: ty-types [--module <完全なモジュール名>]… [--expressions <JSON のファイル>] [--only <JSON のファイル>] [--names <JSON のファイル>] [--implementers <JSON のファイル>] <ファイル…>
        ty-types --serve

ty のプロジェクトの根は今のディレクトリ。標準出力に JSON を 1 つ出す（形は docs/design.md の 10）。
--serve は常駐する。標準入力から 1 行に 1 つの問い（JSON）を読み、標準出力に 1 行に 1 つの答えを書いて flush する。入力が閉じたら終わる。
問いの形は {\"files\": […], \"modules\": […], \"expressions\": {…}, \"only\": {…}, \"names\": {…}, \"implementers\": {…}}（どれも省ける。中身をそのまま入れる）。
問いが読めないときは {\"error\": …} を 1 行返して続ける。
ファイルの名前は今のディレクトリからのパスで出す。--module は何回でも書け、ファイルのパスと混ぜてよい。
--expressions の JSON は {\"<ファイル>\": [[開始, 終了], …]}（バイト位置）。そのファイルの、位置が一致する式だけを出す。
--only の JSON は {\"files\": {\"<ファイル>\": [\"<qualname>\", …]}, \"modules\": {\"<モジュール名>\": [\"<qualname>\", …]}}。
そのファイル・モジュールは、挙げた関数・クラスだけを出す（無い名前は出さない）。
--names の JSON は {\"<モジュール名>\": [\"<A.b>\", …]}。モジュールの中の点でつないだ名前が指す物を、`names` に出す（無ければ null）。
--implementers の JSON は {\"protocols\": {\"<モジュール名>\": [\"<qualname>\", …]}, \"files\": [\"<ファイル>\", …]}。
Protocol のクラスごとに、ファイルのクラスのうちインスタンスを代入できるクラスを `implementers` に出す（Protocol でなければ null）。
";

thread_local! {
    /// 木に出たクラス（`class`・`literal.class`・`typed_dict`・`newtype`）と、クラスの欄のクラスの完全な名前と、その MRO の
    /// 完全な名前（自分と `builtins.object` は除く）。
    /// Why not: 木を組む関数は 40 か所近くから呼ばれ、クラスの型を引数で運ぶと全部を書き換える。出すのは名前だけなので、
    /// 名前と MRO の文字列を、木を組むときに書き留める。
    static CLASS_MRO: RefCell<BTreeMap<String, Vec<String>>> = const { RefCell::new(BTreeMap::new()) };
}

fn main() -> ExitCode {
    let args: Vec<String> = match std::env::args_os().skip(1).map(|a| a.into_string()).collect::<Result<_, _>>() {
        Ok(args) => args,
        Err(a) => {
            eprintln!("ty-types: UTF-8 でない引数: {}", a.to_string_lossy());
            return ExitCode::from(2);
        }
    };
    match args.first().map(String::as_str) {
        None => {
            eprint!("{USAGE}");
            return ExitCode::from(2);
        }
        Some("-h" | "--help") => {
            print!("{USAGE}");
            return ExitCode::SUCCESS;
        }
        _ => {}
    }
    match run(args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("ty-types: {e:#}");
            ExitCode::from(2)
        }
    }
}

fn run(args: Vec<String>) -> Result<()> {
    if args.iter().any(|arg| arg == "--serve") {
        if args.len() != 1 {
            bail!("--serve は単独で使う（ほかの引数は問いの中で渡す）");
        }
        return serve();
    }
    let question = question_from_args(&args)?;
    let cwd = std::fs::canonicalize(std::env::current_dir()?)?;
    let db = project::open(".")?;
    let report = answer(&db, &cwd, &question)?;
    println!("{report}");
    db.forget_storage_on_exit();
    Ok(())
}

/// 常駐（docs/design.md の 10）。ty のデータベースを 1 つ作り、標準入力の 1 行の問いに、標準出力の 1 行で答える。
/// Why not: 使う側は名前を 1 つ引いた答えを見てから次の名前を決めるので、問いのたびに起動すると数秒ずつかかる。
/// データベースは 1 つだけ持ち、問いごとに要るファイルを足す（答えは作ったらすぐ出し、持ち続けない）。
fn serve() -> Result<()> {
    let cwd = std::fs::canonicalize(std::env::current_dir()?)?;
    let db = project::open(".")?;
    let mut out = std::io::stdout().lock();
    for line in std::io::stdin().lock().lines() {
        let line = line.context("標準入力が読めない")?;
        let reply = match serde_json::from_str::<Question>(&line) {
            Ok(question) => answer(&db, &cwd, &question).unwrap_or_else(|e| json!({"error": format!("{e:#}")})),
            Err(e) => json!({"error": format!("問いの JSON が読めない・形が違う: {e}")}),
        };
        writeln!(out, "{reply}")?;
        out.flush()?;
    }
    db.forget_storage_on_exit();
    Ok(())
}

/// 問いの答え（1 回の出力と常駐の 1 行の答えで同じ形）。
fn answer(db: &ProjectDatabase, cwd: &Path, question: &Question) -> Result<Value> {
    // 前の問いで書き留めた MRO を持ち越さない（この問いの木に出たクラスの分だけを出す）
    CLASS_MRO.with(|mro| mro.borrow_mut().clear());
    let expressions: BTreeMap<PathBuf, HashSet<(u32, u32)>> = question
        .expressions
        .iter()
        .map(|(name, positions)| anyhow::Ok((canonical_name(name)?, positions.iter().copied().collect())))
        .collect::<Result<_>>()?;
    let only = only_from(&question.only)?;
    let mut module_names = question.modules.clone();
    for name in only.modules.keys() {
        if !module_names.contains(name) {
            module_names.push(name.clone());
        }
    }
    // --expressions と --only に在って引数に無いファイル・モジュールは、引数に渡したのと同じに読む
    let paths = project::canonical(
        question
            .files
            .iter()
            .map(std::path::absolute)
            .chain(expressions.keys().cloned().map(Ok))
            .chain(only.files.keys().cloned().map(Ok))
            .collect::<std::io::Result<_>>()?,
    )?;
    let files = project::files(db, &paths)?;
    let shown: Vec<String> = paths.iter().map(|p| shown_name(cwd, p)).collect();
    let modules: Vec<(String, Option<File>)> =
        module_names.iter().map(|name| (name.clone(), resolve_file(db, name))).collect();
    // --module で解決したファイルも、ファイルの引数と同じく、読めるか・構文の誤りを確かめてから数える
    let module_files: Vec<File> = modules.iter().filter_map(|(_, file)| *file).collect();
    let module_shown: Vec<String> =
        module_files.iter().map(|file| shown_name(cwd, Path::new(&file.path(db).to_string()))).collect();
    let all_files = [files.clone(), module_files].concat();
    let all_shown = [shown.clone(), module_shown].concat();
    project::check_syntax(db, &all_files, &all_shown)?;
    let mut out = Map::new();
    for ((path, file), name) in paths.iter().zip(&files).zip(&shown) {
        out.insert(name.clone(), file_json(db, cwd, *file, expressions.get(path), only.files.get(path)));
    }
    let mut module_out = Map::new();
    for (name, file) in &modules {
        let value = match file {
            Some(file) => {
                let (functions, classes) = definitions_json(db, cwd, *file, only.modules.get(name));
                let file_name = shown_name(cwd, Path::new(&file.path(db).to_string()));
                json!({"file": file_name, "functions": functions, "classes": classes})
            }
            None => json!({"error": "unresolved"}),
        };
        module_out.insert(name.clone(), value);
    }
    // 名前の答えも、クラスの MRO を書き留める（MRO は下の取り出しより前に書く）
    let names_out = question.names.as_ref().map(|names| names_json(db, cwd, names));
    let implementers_out =
        question.implementers.as_ref().map(|implementers| implementers_json(db, implementers)).transpose()?;
    // 木を組むときに書き留めたクラスの MRO（木を組み終えた後に出す。出す前に空にする）
    let class_mro: Map<String, Value> = CLASS_MRO
        .with(|mro| std::mem::take(&mut *mro.borrow_mut()))
        .into_iter()
        .map(|(name, bases)| (name, json!(bases)))
        .collect();
    let mut report = json!({"class_mro": class_mro, "files": out, "modules": module_out});
    if let Some(names_out) = names_out {
        report["names"] = names_out;
    }
    if let Some(implementers_out) = implementers_out {
        report["implementers"] = implementers_out;
    }
    Ok(report)
}

/// 問い（ファイルの引数と `--expressions`・`--only`・`--names` の JSON のファイル、または常駐の 1 行）。
/// ファイルの JSON は中身をそのまま読む（引数の並びと JSON の形を、常駐と同じ `Question` に写す）。
/// Why not: 常駐の 1 行と 1 回の起動で、問いの形を別々に読むと 2 つの作りになるので、読む所を 1 つにする。
#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
struct Question {
    files: Vec<String>,
    modules: Vec<String>,
    expressions: BTreeMap<String, Vec<(u32, u32)>>,
    only: OnlyQuestion,
    names: Option<BTreeMap<String, Vec<String>>>,
    implementers: Option<ImplementersQuestion>,
}

/// `implementers` の中身（Protocol のクラスのモジュールごとの qualname と、代入できるクラスを探すファイル）。
#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
struct ImplementersQuestion {
    protocols: BTreeMap<String, Vec<String>>,
    files: Vec<String>,
}

/// `only` の中身（`files` と `modules` の名前ごとの qualname）。
#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
struct OnlyQuestion {
    files: BTreeMap<String, Vec<String>>,
    modules: BTreeMap<String, Vec<String>>,
}

/// コマンドの引数から問いを作る。`--expressions`・`--only`・`--names` の JSON のファイルは、中身を読んで `Question` に入れる。
fn question_from_args(args: &[String]) -> Result<Question> {
    let Args { files, modules, expressions, only, names, implementers } = split_args(args)?;
    Ok(Question {
        files,
        modules,
        expressions: read_json(expressions, "--expressions")?.unwrap_or_default(),
        only: read_json(only, "--only")?.unwrap_or_default(),
        names: read_json(names, "--names")?,
        implementers: read_json(implementers, "--implementers")?,
    })
}

/// オプションの JSON のファイルを読む。ファイルが無ければ `None`（その鍵を出さない・空にする）。
fn read_json<T: DeserializeOwned>(file: Option<String>, option: &str) -> Result<Option<T>> {
    let Some(file) = file else {
        return Ok(None);
    };
    let text = std::fs::read_to_string(&file).with_context(|| format!("{option} の JSON が読めない: {file}"))?;
    serde_json::from_str(&text).with_context(|| format!("{option} の JSON の形が違う: {file}")).map(Some)
}

/// コマンドの引数を分けたもの（ファイルのパス・`--module` の名前・`--expressions`・`--only`・`--names` の JSON のファイル）。
struct Args {
    files: Vec<String>,
    modules: Vec<String>,
    expressions: Option<String>,
    only: Option<String>,
    names: Option<String>,
    implementers: Option<String>,
}

/// 引数を分ける。`--module` の後に名前が、`--expressions`・`--only` の後に JSON のファイルが無ければ使い方の誤り。
fn split_args(args: &[String]) -> Result<Args> {
    let mut files = Vec::new();
    let mut modules = Vec::new();
    let mut expressions = None;
    let mut only = None;
    let mut names = None;
    let mut implementers = None;
    let mut rest = args.iter();
    while let Some(arg) = rest.next() {
        if arg == "--module" {
            let Some(name) = rest.next() else {
                bail!("--module の後に完全なモジュール名が要る");
            };
            modules.push(name.clone());
        } else if arg == "--expressions" {
            let Some(file) = rest.next() else {
                bail!("--expressions の後に JSON のファイルが要る");
            };
            expressions = Some(file.clone());
        } else if arg == "--only" {
            let Some(file) = rest.next() else {
                bail!("--only の後に JSON のファイルが要る");
            };
            only = Some(file.clone());
        } else if arg == "--names" {
            let Some(file) = rest.next() else {
                bail!("--names の後に JSON のファイルが要る");
            };
            names = Some(file.clone());
        } else if arg == "--implementers" {
            let Some(file) = rest.next() else {
                bail!("--implementers の後に JSON のファイルが要る");
            };
            implementers = Some(file.clone());
        } else {
            files.push(arg.clone());
        }
    }
    Ok(Args { files, modules, expressions, only, names, implementers })
}

/// `--only` で挙げた、ファイル（正規の絶対パス）・モジュールごとの qualname の集まり。
#[derive(Default)]
struct Only {
    files: BTreeMap<PathBuf, HashSet<String>>,
    modules: BTreeMap<String, HashSet<String>>,
}

/// `--only` の中身を、ファイル（正規の絶対パス）ごとの集まりにする。空なら全部出す（挙げていない物は `wanted` で全部）。
/// Why not: 数百のライブラリのモジュールを全部の関数・クラスまで出すと 770 MB を使う。使う側が要るのは分かっている名前だけで、
/// 挙げた物だけを出す。
fn only_from(question: &OnlyQuestion) -> Result<Only> {
    let files = question
        .files
        .iter()
        .map(|(name, qualnames)| anyhow::Ok((canonical_name(name)?, qualnames.iter().cloned().collect())))
        .collect::<Result<_>>()?;
    let modules =
        question.modules.iter().map(|(name, qualnames)| (name.clone(), qualnames.iter().cloned().collect())).collect();
    Ok(Only { files, modules })
}

/// 問いの中のファイルの名前を、今のディレクトリからの絶対パスにしてから正規にする（`--expressions`・`--only` の鍵）。
fn canonical_name(name: &str) -> Result<PathBuf> {
    Ok(std::fs::canonicalize(std::path::absolute(name)?)?)
}

/// `only` に挙がった名前か。`None`（`--only` で挙げていない）は全部。
fn wanted(only: Option<&HashSet<String>>, name: &str) -> bool {
    only.is_none_or(|names| names.contains(name))
}

/// `--names` の答え（`{"<モジュール名>": {"<qualname>": 答え または null}}`）。解けないモジュールの名前は全部 `null`。
fn names_json(db: &ProjectDatabase, cwd: &Path, names: &BTreeMap<String, Vec<String>>) -> Value {
    let mut out = Map::new();
    for (module_name, qualnames) in names {
        let module = resolve_module_named(db, module_name);
        let answers: Map<String, Value> = qualnames
            .iter()
            .map(|qualname| {
                let answer = module.and_then(|module| named_member(db, cwd, module, qualname));
                (qualname.clone(), answer.unwrap_or(Value::Null))
            })
            .collect();
        out.insert(module_name.clone(), Value::Object(answers));
    }
    Value::Object(out)
}

/// `implementers` の答え（`{"<モジュール名>": {"<qualname>": [クラスの完全な名前…] または null}}`）。名前は `--names` と同じに引き、
/// Protocol のクラスでない・引けない名前は `null`。ファイルのクラス（関数の中の物も）のうち、インスタンスを Protocol のインスタンスに
/// 代入できると ty が答えたクラスを、ファイルの順・定義の順に並べる。Protocol のクラス自身と、ほかの Protocol のクラスは並べない
/// （インスタンスを作れない）。並べたクラスの MRO は `class_mro` に足す。
fn implementers_json(db: &ProjectDatabase, question: &ImplementersQuestion) -> Result<Value> {
    let paths = project::canonical(question.files.iter().map(std::path::absolute).collect::<std::io::Result<_>>()?)?;
    let files = project::files(db, &paths)?;
    let mut classes = Vec::new();
    for file in &files {
        let program_file = db.program_file(*file);
        let model = SemanticModel::new(db, program_file);
        let env = model.program_environment();
        let module = parsed_module(db, program_file.python_file(db)).load(db);
        for scope in semantic_index(db, program_file).scope_ids() {
            let Some(class) = scope.node(db).as_class() else {
                continue;
            };
            let class_ty = binding_type(db, class.node(&module).definition(&model));
            let (Type::ClassLiteral(literal), Some(instance)) =
                (class_ty, class_ty.to_instance_approximation(db, &env))
            else {
                continue;
            };
            if !matches!(instance, Type::ProtocolInstance(_)) {
                classes.push((literal, instance, env.clone()));
            }
        }
    }
    let mut out = Map::new();
    for (module_name, qualnames) in &question.protocols {
        let module = resolve_module_named(db, module_name);
        let answers: Map<String, Value> = qualnames
            .iter()
            .map(|qualname| {
                let protocol = module.and_then(|module| protocol_instance(db, module, qualname));
                let answer = protocol.map_or(Value::Null, |protocol| {
                    let names: Vec<String> = classes
                        .iter()
                        .filter(|(_, instance, env)| instance.is_assignable_to(db, env, protocol))
                        .filter_map(|(literal, _, _)| remember_class(db, *literal))
                        .collect();
                    json!(names)
                });
                (qualname.clone(), answer)
            })
            .collect();
        out.insert(module_name.clone(), Value::Object(answers));
    }
    Ok(Value::Object(out))
}

/// モジュールの中の名前（`--names` と同じ引き方）が Protocol のクラスなら、そのインスタンスの型。
fn protocol_instance<'db>(db: &'db ProjectDatabase, module: Module<'db>, qualname: &str) -> Option<Type<'db>> {
    let model = SemanticModel::new(db, db.program_file(module.file(db)?));
    let ty = member_type(db, &model, module, qualname)?;
    let Type::ClassLiteral(_) = ty else {
        return None;
    };
    ty.to_instance_approximation(db, &model.program_environment())
        .filter(|instance| matches!(instance, Type::ProtocolInstance(_)))
}

/// モジュールの中の点でつないだ名前（`A.b`）の答え（名前は `member_type` で引く）。引けなければ `None`。
fn named_member<'db>(db: &'db ProjectDatabase, cwd: &Path, module: Module<'db>, qualname: &str) -> Option<Value> {
    let program_file = db.program_file(module.file(db)?);
    let model = SemanticModel::new(db, program_file);
    let ty = member_type(db, &model, module, qualname)?;
    let mut answer = answer_json(db, cwd, &model, global_scope(db, program_file), ty);
    let is_value = ["function", "class", "module"].iter().all(|key| answer.get(key).is_none());
    if is_value && !qualname.contains('.') {
        answer["definitions"] = Value::Array(value_definitions(db, &model, module, qualname));
    }
    Some(answer)
}

/// モジュールの中の点でつないだ名前の型。モジュールの型から、名前の部分を先頭から 1 つずつ ty のメンバーとして引く。途中がクラスなら、
/// そのクラス自身の MRO（クラスの本体・継承した定義）から引く。途中で無い・未束縛の部分があれば `None`。
/// Why not: クラスの型に `static_member` を使うと、メタクラス（`type`）の属性・`__getattr__` の答えに落ちる。
fn member_type<'db>(
    db: &'db ProjectDatabase,
    model: &SemanticModel<'db>,
    module: Module<'db>,
    qualname: &str,
) -> Option<Type<'db>> {
    let env = model.program_environment();
    let mut ty = Type::module_literal(db, model.program_file(), module);
    for part in qualname.split('.') {
        ty = match ty {
            Type::ClassLiteral(class) => {
                class.class_member(db, &env, part, MemberLookupPolicy::default()).place.ignore_possibly_undefined()?
            }
            _ => ty.static_member(db, &env, part).ignore_possibly_undefined()?,
        };
    }
    Some(ty)
}

/// モジュールの値（関数・クラス・モジュールでない名前）を定義した文の、モジュールの完全な名前と名前。`from x import y`・
/// `from x import *` は、ty の「定義へ移動」と同じ処理（`definitions_for_imported_symbol`）で元の定義までたどる。
/// 条件で定義が分かれる名前は、全部の定義を並べる（同じ物は 1 つ）。
/// Why not: 値の型からは定義の場所が分からない（`decimal.ROUND_DOWN` の型は字のリテラル）。
fn value_definitions<'db>(
    db: &'db ProjectDatabase,
    model: &SemanticModel<'db>,
    module: Module<'db>,
    name: &str,
) -> Vec<Value> {
    let Some(resolution) = model.definitions_for_module_global(module, name) else {
        return Vec::new();
    };
    let mut out: Vec<Value> = Vec::new();
    for &definition in resolution.definitions() {
        let program_file = definition.program_file(db);
        let parsed = parsed_module(db, program_file.python_file(db)).load(db);
        let file_model = SemanticModel::new(db, program_file);
        let resolved = match definition.kind(db) {
            DefinitionKind::ImportFrom(import) => definitions_for_imported_symbol(
                &file_model,
                import.import(&parsed),
                import.alias(&parsed).name.as_str(),
                ImportAliasResolution::ResolveAliases,
            ),
            DefinitionKind::StarImport(star) => definitions_for_imported_symbol(
                &file_model,
                star.import(&parsed),
                name,
                ImportAliasResolution::ResolveAliases,
            ),
            _ => vec![ResolvedDefinition::Definition(definition)],
        };
        for found in resolved {
            if let ResolvedDefinition::Definition(found) = found {
                // Why not `Definition::name`: 注釈付きの代入・Enum のメンバーなどの種類では名前を返さない。
                let defined = place_table(db, found.scope(db)).place(found.place(db)).to_string();
                let entry = json!({"module": module_name(db, found.program_file(db)), "name": defined});
                if !out.contains(&entry) {
                    out.push(entry);
                }
            }
        }
    }
    out
}

/// 名前が指す物の答え。`type` は値の型の木。`annotation` は、その名前を型の注釈として使ったときの型の木（型として使えない物は鍵を出さない）。
/// 関数・クラスは宣言と完全な名前と定義のファイル、モジュールは名前を足す。
/// Why not: `type` からは注釈の意味が分からない。`Annotated`・別名・`NewType` は値として特別な形なので、型の式として読む ty の処理（`in_type_expression`）の答えを使う。
fn answer_json<'db>(
    db: &'db ProjectDatabase,
    cwd: &Path,
    model: &SemanticModel<'db>,
    scope: ScopeId<'db>,
    ty: Type<'db>,
) -> Value {
    let mut answer = Map::new();
    answer.insert("type".to_owned(), tree(db, model, ty, &[]));
    if let Ok(annotation) = ty.in_type_expression(db, scope, None, InferenceFlags::empty()) {
        answer.insert("annotation".to_owned(), tree(db, model, annotation, &[]));
    }
    match ty {
        Type::FunctionLiteral(function) => {
            if let Some((declaration, file, source)) = function_declaration(db, cwd, function) {
                answer.insert("function".to_owned(), declaration);
                answer.insert("file".to_owned(), json!(file));
                if let Some(source) = source {
                    answer.insert("source".to_owned(), source);
                }
            }
        }
        Type::ClassLiteral(class) => {
            if let Some((declaration, file, source)) = class_declaration(db, cwd, model, class) {
                answer.insert("class".to_owned(), declaration);
                answer.insert("file".to_owned(), json!(file));
                if let Some(source) = source {
                    answer.insert("source".to_owned(), source);
                }
            }
        }
        Type::ModuleLiteral(module) => {
            answer.insert("module".to_owned(), json!(module.module(db).name(db).as_str()));
        }
        _ => {}
    }
    Value::Object(answer)
}

/// 関数の宣言（定義のファイルの構文木で `function_json` を作り、完全な名前を足す）と、定義のファイルの名前と、本物のソースの位置。
/// 定義が `def` でなければ `None`。
fn function_declaration<'db>(
    db: &'db ProjectDatabase,
    cwd: &Path,
    function: FunctionType<'db>,
) -> Option<(Value, String, Option<Value>)> {
    let definition = function.definition(db);
    let program_file = definition.program_file(db);
    let module = parsed_module(db, program_file.python_file(db)).load(db);
    let DefinitionKind::Function(def) = definition.kind(db) else {
        return None;
    };
    let node = def.node(&module);
    let file = program_file.python_file(db).file(db);
    let line = line_index(db, file).line_index(node.range().start()).get();
    let model = SemanticModel::new(db, program_file);
    let mut declaration = function_json(db, &model, function, node, line);
    declaration["name"] = json!(function_name(db, function));
    let source = source_location(db, cwd, definition);
    Some((declaration, shown_name(cwd, Path::new(&file.path(db).to_string())), source))
}

/// クラスの宣言（定義のファイルの本体で `class_json` を作り、完全な名前を足す）と、定義のファイルの名前と、本物のソースの位置。
/// ty が作ったクラスは `None`。
fn class_declaration<'db>(
    db: &'db ProjectDatabase,
    cwd: &Path,
    model: &SemanticModel<'db>,
    class: ClassLiteral<'db>,
) -> Option<(Value, String, Option<Value>)> {
    let name = class_full_name(db, class)?;
    let ClassLiteral::Static(static_class) = class else {
        return None;
    };
    let body = static_class.body_scope(db);
    let program_file = body.program_file(db);
    let module = parsed_module(db, program_file.python_file(db)).load(db);
    let NodeWithScopeKind::Class(node) = body.node(db) else {
        return None;
    };
    let file = program_file.python_file(db).file(db);
    let line = line_index(db, file).line_index(node.node(&module).range().start()).get();
    let mut declaration = class_json(db, model, class, line);
    declaration["name"] = json!(name);
    // Why not: `model` は名前を引いた側のファイルの物（別のモジュールから import した class は別のファイルに在る）。定義は
    // クラス自身のファイルの意味論モデルで引く。
    let own_model = SemanticModel::new(db, program_file);
    let source = source_location(db, cwd, node.node(&module).definition(&own_model));
    Some((declaration, shown_name(cwd, Path::new(&file.path(db).to_string())), source))
}

/// 定義の本物のソース（`.py`）の位置（`{"file": …, "line": …}`）。定義が型の定義ファイル（`.pyi`）に在り、ty が本物の定義を
/// 引けたときだけ。定義がもともと `.py` なら `None`（ty が stub を対応付けない）。
/// ty の stub の対応付け（エディタの「定義へ移動」が使う `map_stub_definition`）をそのまま使う。
/// Why not: 標準ライブラリや `-stubs` のパッケージの場所を自作で組み立てると、ty のモジュールの解決と違う所を指すので、ty に聞く。
fn source_location<'db>(db: &'db ProjectDatabase, cwd: &Path, definition: Definition<'db>) -> Option<Value> {
    let cached_root = ty_ide::cached_vendored_root(db);
    let real = map_stub_definition(db, &ResolvedDefinition::Definition(definition), cached_root.as_deref())?;
    let target = real.first()?.focus_range(db);
    let file = target.file();
    let line = line_index(db, file).line_index(target.range().start()).get();
    Some(json!({"file": shown_name(cwd, Path::new(&file.path(db).to_string())), "line": line}))
}

/// 答え（定義の JSON）に `source` の鍵を足す。`None`（引けない・`.py` の定義）なら何もしない。
fn add_source(value: &mut Value, source: Option<Value>) {
    if let Some(source) = source {
        value["source"] = source;
    }
}

/// クラスの宣言の JSON（行・基底・欄）。MRO は木を組むときと同じく書き留める（`remember_class`）。
fn class_json<'db>(
    db: &'db ProjectDatabase,
    model: &SemanticModel<'db>,
    class: ClassLiteral<'db>,
    line: usize,
) -> Value {
    remember_class(db, class);
    let fields = annotated_fields(db, model, class);
    let bases: Vec<Value> = class.explicit_bases(db).iter().map(|t| tree(db, model, *t, &[])).collect();
    json!({"line": line, "bases": bases, "fields": fields})
}

/// 出す名前。今のディレクトリの下なら今のディレクトリからのパス、そうでなければ ty が解決したパスのまま。
fn shown_name(cwd: &Path, path: &Path) -> String {
    path.strip_prefix(cwd).unwrap_or(path).display().to_string()
}

/// `--module` の名前を、ty のモジュールの解決でファイルにする。解決できなければ `None`（名前が正しくない・ファイルの無い
/// 名前空間のパッケージも含む）。
fn resolve_file(db: &ProjectDatabase, name: &str) -> Option<File> {
    resolve_module_named(db, name)?.file(db)
}

/// モジュールの名前を、ty のモジュールの解決で解く。ファイルを持たない名前空間のパッケージは解けないものとする（`resolve_file` と同じ）。
/// プロジェクトの解決の環境で解き、特定のファイルからの import として解かない。
fn resolve_module_named<'db>(db: &'db ProjectDatabase, name: &str) -> Option<Module<'db>> {
    let name = ModuleName::new(name)?;
    let environment = db.project().program(db).resolver_environment(db);
    resolve_module_confident(db, environment, &name).filter(|module| module.file(db).is_some())
}

/// 1 つのファイルの、関数・クラスの型。`positions` が `Some` のときだけ、聞かれた位置の式の型を `expressions` に入れる。
fn file_json(
    db: &ProjectDatabase,
    cwd: &Path,
    file: File,
    positions: Option<&HashSet<(u32, u32)>>,
    only: Option<&HashSet<String>>,
) -> Value {
    let (functions, classes) = definitions_json(db, cwd, file, only);
    let mut out = json!({"functions": functions, "classes": classes});
    if let Some(positions) = positions {
        out["expressions"] = json!(expressions_json(db, file, positions));
    }
    out
}

/// 1 つのファイルの、関数とクラスの宣言の型（式は入れない。`--module` で解決したファイルも同じ）。`only` が `Some` のときは、
/// 挙げた qualname の関数・クラスだけを出し、挙げていない定義には型を推論しない。
/// Why not: 推論は定義ごとに ty を呼ぶので、挙げていない定義まで回すと、使わない型の分だけ時間とメモリを使う。
fn definitions_json(
    db: &ProjectDatabase,
    cwd: &Path,
    file: File,
    only: Option<&HashSet<String>>,
) -> (Map<String, Value>, Map<String, Value>) {
    let program_file = db.program_file(file);
    let module = parsed_module(db, program_file.python_file(db)).load(db);
    let model = SemanticModel::new(db, program_file);
    let lines = line_index(db, file);
    let mut functions = Map::new();
    let mut classes = Map::new();
    for scope in semantic_index(db, program_file).scope_ids() {
        match scope.node(db) {
            NodeWithScopeKind::Function(f) => {
                let name = qualified_name(db, scope);
                if !wanted(only, &name) {
                    continue;
                }
                let node = f.node(&module);
                let definition = node.definition(&model);
                // 同じ名前の関数（overload・条件での再定義）は、後に書いた物で上書きする
                let Some(function) = infer_definition_types(db, definition).function_type(definition) else {
                    continue;
                };
                let line = lines.line_index(node.range().start());
                let mut value = function_json(db, &model, function, node, line.get());
                add_source(&mut value, source_location(db, cwd, definition));
                functions.insert(name, value);
            }
            NodeWithScopeKind::Class(c) => {
                let name = qualified_name(db, scope);
                if !wanted(only, &name) {
                    continue;
                }
                let node = c.node(&module);
                let definition = node.definition(&model);
                let line = lines.line_index(node.range().start());
                if let Some(class) = class_literal_of(db, definition) {
                    let mut value = class_json(db, &model, class, line.get());
                    add_source(&mut value, source_location(db, cwd, definition));
                    classes.insert(name, value);
                }
            }
            _ => {}
        }
    }
    (functions, classes)
}

/// 1 つのファイルの中の式のうち、聞かれた位置（`positions`）のもので、ty が型を答えるもの。
/// Why not: 全部の式の型を出すと 1,600 ファイルで 40 万件を超え、使う側が数 GB のメモリを使う。位置は型推論の前に見て、
/// 聞かれていない式には `inferred_type` を呼ばない。
fn expressions_json(db: &ProjectDatabase, file: File, positions: &HashSet<(u32, u32)>) -> Vec<Value> {
    let program_file = db.program_file(file);
    let module = parsed_module(db, program_file.python_file(db)).load(db);
    let model = SemanticModel::new(db, program_file);
    let mut exprs = Exprs::default();
    walk_body(&mut exprs, &module.syntax().body);
    exprs
        .found
        .iter()
        .filter(|e| positions.contains(&(e.start().to_u32(), e.end().to_u32())))
        .filter_map(|e| {
            let ty = e.inferred_type(&model)?;
            let mut value =
                json!({"start": e.start().to_u32(), "end": e.end().to_u32(), "type": tree(db, &model, ty, &[])});
            if let Expr::Call(call) = e
                && let Some(parameters) = call_parameters(db, &model, call)
            {
                value["call"] = json!({"parameters": parameters});
            }
            Some(value)
        })
        .collect()
}

/// 呼び出しの式に ty が当てた宣言の引数（overload は引数の型で選んだ物）。型は、この呼び出しの引数の型から決めた型の変数を
/// 当てはめた型。受け手から呼ぶメソッドの `self`・クラスを呼ぶときの `self`・`cls` は並びに入らない。宣言の引数と表示する
/// 引数が一致しない物（`ParamSpec` の宣言など）は答えない。
fn call_parameters<'db>(db: &'db ProjectDatabase, model: &SemanticModel<'db>, call: &ExprCall) -> Option<Vec<Value>> {
    let details = resolved_call_signature(model, call)?;
    let declared = details.signature.parameters().as_slice();
    if declared.len() != details.parameters.len() {
        return None;
    }
    Some(
        declared
            .iter()
            .zip(&details.parameters)
            .map(|(parameter, shown)| {
                let (kind, has_default) = match parameter.kind() {
                    ParameterKind::PositionalOnly { default_type, .. } => ("positional_only", default_type.is_some()),
                    ParameterKind::PositionalOrKeyword { default_type, .. } => {
                        ("positional_or_keyword", default_type.is_some())
                    }
                    ParameterKind::Variadic { .. } => ("var_positional", false),
                    ParameterKind::KeywordOnly { default_type, .. } => ("keyword_only", default_type.is_some()),
                    ParameterKind::KeywordVariadic { .. } => ("var_keyword", false),
                };
                let name = parameter.name().map_or("", |n| n.as_str());
                json!({"name": name, "kind": kind, "has_default": has_default, "type": tree(db, model, shown.ty, &[])})
            })
            .collect(),
    )
}

/// 定義のクラスの型。デコレータがあれば、デコレータを当てる前の型（ty が定義に付けた型）。
fn class_literal_of<'db>(db: &'db ProjectDatabase, definition: Definition<'db>) -> Option<ClassLiteral<'db>> {
    let ty = infer_definition_types(db, definition).undecorated_type().unwrap_or_else(|| binding_type(db, definition));
    match ty {
        Type::ClassLiteral(class) => Some(class),
        _ => None,
    }
}

/// 関数の宣言（引数の名前・種類・既定値の有無・注釈の型と、戻り値の型）。デコレータの型、async か、overload の宣言の並び。
fn function_json<'db>(
    db: &'db ProjectDatabase,
    model: &SemanticModel<'db>,
    function: FunctionType<'db>,
    node: &StmtFunctionDef,
    line: usize,
) -> Value {
    let (parameters, result) = signature_parts(db, model, &declaration(db, function), node);
    let decorators: Vec<Value> = node
        .decorator_list
        .iter()
        // Why not: ty が答えないデコレータを捨てると、並びの位置が合わなくなるので null で残す
        .map(|d| d.expression.inferred_type(model).map_or(Value::Null, |ty| tree(db, model, ty, &[])))
        .collect();
    let (overloads, _implementation) = function.overloads_and_implementation(db);
    let overloads: Vec<Value> = overloads
        .iter()
        .filter_map(|literal| {
            let definition = literal.definition(db);
            let overload = infer_definition_types(db, definition).function_type(definition)?;
            let module = parsed_module(db, definition.program_file(db).python_file(db)).load(db);
            let DefinitionKind::Function(def) = definition.kind(db) else {
                return None;
            };
            let (parameters, result) = signature_parts(db, model, &declaration(db, overload), def.node(&module));
            Some(json!({"parameters": parameters, "result": result}))
        })
        .collect();
    json!({
        "line": line,
        "parameters": parameters,
        "result": result,
        "decorators": decorators,
        "is_async": node.is_async,
        "overloads": overloads,
    })
}

/// 関数の宣言の、実装自身の宣言。同じ名前の overload の宣言は、それぞれの定義が 1 つの宣言を持つ。実装（最後の定義）は
/// overload の宣言の並びを持つので、実装自身の宣言を使う。
fn declaration<'db>(db: &'db ProjectDatabase, function: FunctionType<'db>) -> Signature<'db> {
    let own: Vec<&Signature<'db>> = function.signature(db).iter().collect();
    match own.as_slice() {
        [only] => (*only).clone(),
        _ => function.last_definition_signature(db).clone(),
    }
}

/// 宣言の引数の並びと戻り値の型。引数の並びと種類と既定値の有無は、定義の文が書いた引数から取る。
/// Why not: ty の宣言の引数は、`**kw: Unpack[TD]` を TD の鍵ごとのキーワード専用の引数に開いて持つので、宣言の並びをそのまま使うと
/// 書かれた `**kw` が無くなり、鍵が引数として並ぶ。型だけを宣言から名前で引く。
fn signature_parts<'db>(
    db: &'db ProjectDatabase,
    model: &SemanticModel<'db>,
    signature: &Signature<'db>,
    node: &StmtFunctionDef,
) -> (Vec<Value>, Value) {
    let declared = signature.parameters().as_slice();
    let written = &node.parameters;
    let mut parameters: Vec<Value> = Vec::new();
    for p in &written.posonlyargs {
        parameters.push(named_parameter(db, model, declared, "positional_only", &p.parameter, p.default.is_some()));
    }
    for p in &written.args {
        parameters.push(named_parameter(
            db,
            model,
            declared,
            "positional_or_keyword",
            &p.parameter,
            p.default.is_some(),
        ));
    }
    if let Some(p) = &written.vararg {
        parameters.push(named_parameter(db, model, declared, "var_positional", p, false));
    }
    for p in &written.kwonlyargs {
        parameters.push(named_parameter(db, model, declared, "keyword_only", &p.parameter, p.default.is_some()));
    }
    if let Some(p) = &written.kwarg {
        parameters.push(var_keyword_parameter(db, model, declared, p));
    }
    (parameters, tree(db, model, signature.return_ty, &[]))
}

/// 書かれた引数の 1 つ。型は、同じ名前の宣言の引数が持つ型（注釈の型、無ければ ty が本体で決めた型）。
fn named_parameter<'db>(
    db: &'db ProjectDatabase,
    model: &SemanticModel<'db>,
    declared: &[Parameter<'db>],
    kind: &str,
    parameter: &ruff_python_ast::Parameter,
    has_default: bool,
) -> Value {
    let name = parameter.name.as_str();
    let ty = declared
        .iter()
        .find(|p| p.name().is_some_and(|n| n.as_str() == name))
        .map_or(Type::Dynamic(DynamicType::Unknown), |p| parameter_type(db, p));
    json!({"name": name, "kind": kind, "has_default": has_default, "type": tree(db, model, ty, &[])})
}

/// 書かれた `**kwargs`。注釈があれば注釈の式の型（`**kw: Unpack[TD]` は TD）。宣言に残る `**kwargs` は注釈が無いときだけ使う。
/// Why not: 宣言の `**kw` は TD を開くので残らない。注釈の式の型を先に使わないと、TD の型が失われる。
fn var_keyword_parameter<'db>(
    db: &'db ProjectDatabase,
    model: &SemanticModel<'db>,
    declared: &[Parameter<'db>],
    parameter: &ruff_python_ast::Parameter,
) -> Value {
    let ty = match parameter.annotation() {
        Some(annotation) => annotation.inferred_type(model).unwrap_or(Type::Dynamic(DynamicType::Unknown)),
        None => declared
            .iter()
            .find(|p| matches!(p.kind(), ParameterKind::KeywordVariadic { .. }))
            .map_or(Type::Dynamic(DynamicType::Unknown), |p| parameter_type(db, p)),
    };
    json!({"name": parameter.name.as_str(), "kind": "var_keyword", "has_default": false, "type": tree(db, model, ty, &[])})
}

/// 引数の型。注釈があればその型、無ければ ty が本体で決めた型（既定値からの推論など。注釈の無い引数の宣言の型は Unknown）。
fn parameter_type<'db>(db: &'db ProjectDatabase, parameter: &Parameter<'db>) -> Type<'db> {
    match parameter.definition() {
        Some(definition) if !parameter.should_annotation_be_displayed() => binding_type(db, definition),
        _ => parameter.annotated_type(),
    }
}

/// クラスの欄。クラス本体で注釈のある名前（直下の `x: T` の文）を、MRO の順に、基底クラスで注釈のある名前も足す
/// （`builtins.object` は除く）。同じ名前を複数のクラスが宣言していたら、MRO で先のクラスの 1 件だけ。型は、クラスのメンバー
/// として ty が答える型（継承・型の引数の当てはめは ty が行う）。`owner` は宣言したクラスの完全な名前。
/// Why not: 基底の本体の注釈の型をそのまま書くと、ジェネリックの基底で型の引数が当たらないので、クラスのメンバーとして聞く。
fn annotated_fields<'db>(db: &'db ProjectDatabase, model: &SemanticModel<'db>, class: ClassLiteral<'db>) -> Vec<Value> {
    let env = model.program_environment();
    let mut seen = HashSet::new();
    let mut fields = Vec::new();
    for base in class.iter_mro(db) {
        let Some(base) = base.into_class() else { continue };
        let literal = base.class_literal(db);
        let Some(owner) = class_full_name(db, literal) else { continue };
        if owner == "builtins.object" {
            continue;
        }
        for name in annotated_names(db, literal) {
            if !seen.insert(name.clone()) {
                continue;
            }
            let member = class.class_member(db, &env, &name, MemberLookupPolicy::default());
            let Some(ty) = member.place.ignore_possibly_undefined() else { continue };
            fields.push(json!({"name": name, "owner": owner, "type": tree(db, model, ty, &[])}));
        }
    }
    fields
}

/// クラス本体の直下で注釈のある名前（`x: T` の文の名前）。基底は別のファイルのこともあるので、定義のファイルの構文木から読む。
fn annotated_names<'db>(db: &'db ProjectDatabase, class: ClassLiteral<'db>) -> Vec<String> {
    let ClassLiteral::Static(class) = class else { return Vec::new() };
    let scope = class.body_scope(db);
    let module = parsed_module(db, scope.program_file(db).python_file(db)).load(db);
    let NodeWithScopeKind::Class(node) = scope.node(db) else { return Vec::new() };
    node.node(&module)
        .body
        .iter()
        .filter_map(|stmt| {
            let Stmt::AnnAssign(assign) = stmt else { return None };
            let Expr::Name(name) = assign.target.as_ref() else { return None };
            Some(name.id.as_str().to_owned())
        })
        .collect()
}

/// 型の木（docs/design.md の 10）。どれにも当たらない型は、その enum の variant の名前を `other` に書く。
/// `open` は、今開いている途中の別名の集まり。別名の値の中でその別名にもう一度当たったら、値を開かず名前だけを書く。
/// Why not: 再帰する別名（`type J = int | list[J]`）の値を開き続けるとスタックが尽きるので、戻ったところで止める。
fn tree<'db>(
    db: &'db ProjectDatabase,
    model: &SemanticModel<'db>,
    ty: Type<'db>,
    open: &[TypeAliasType<'db>],
) -> Value {
    match ty {
        Type::Dynamic(d) => json!({"dynamic": dynamic_name(d)}),
        Type::Never => json!({"never": true}),
        Type::FunctionLiteral(f) => json!({"function": function_name(db, f)}),
        Type::Callable(c) => callable(db, model, c, open),
        Type::ModuleLiteral(m) => json!({"module": m.module(db).name(db).as_str()}),
        Type::ClassLiteral(c) => json!({"type_of": instance_of(db, model, ClassType::NonGeneric(c), open)}),
        Type::GenericAlias(a) => json!({"type_of": instance_of(db, model, ClassType::Generic(a), open)}),
        Type::SubclassOf(s) => match s.subclass_of() {
            SubclassOfInner::Class(class) => json!({"type_of": instance_of(db, model, class, open)}),
            SubclassOfInner::TypeVar(t) => json!({"type_of": {"typevar": t.typevar(db).name(db).as_str()}}),
            SubclassOfInner::Dynamic(d) => json!({"type_of": {"dynamic": dynamic_name(d)}}),
            SubclassOfInner::Protocol(_) => json!({"other": "SubclassOfProtocol"}),
        },
        Type::NominalInstance(n) => nominal(db, model, n, open),
        Type::ProtocolInstance(p) => protocol(db, model, p, open),
        Type::NewTypeInstance(n) => {
            let name = defined_name(db, n.definition(db).scope(db), n.name(db).as_str());
            let base = n.concrete_base_type(db);
            remember_newtype(db, model, &name, base);
            json!({"newtype": name, "base": tree(db, model, base, open)})
        }
        Type::BoundMethod(m) => match m.function(db) {
            Some(function) => {
                json!({"bound_method": {"function": function_name(db, function), "self": tree(db, model, m.self_instance(db), open)}})
            }
            None => json!({"other": variant_name(&ty)}),
        },
        Type::PropertyInstance(p) => {
            let getter = p.getter(db).map_or(Value::Null, |getter| tree(db, model, getter, open));
            let mut property = json!({"getter": getter});
            // Why not: 書けるかは setter の有無で決まる。鍵を無い時も null で出すと、有る・無いが木の形で分からなくなる。
            if let Some(setter) = p.setter(db) {
                property["setter"] = tree(db, model, setter, open);
            }
            json!({"property": property})
        }
        Type::AlwaysTruthy => json!({"truthiness": "truthy"}),
        Type::AlwaysFalsy => json!({"truthiness": "falsy"}),
        Type::LiteralValue(l) => literal(db, model, l),
        Type::Union(u) => {
            let elements: Vec<Value> = u.elements(db).iter().map(|t| tree(db, model, *t, open)).collect();
            json!({"union": elements})
        }
        Type::Intersection(i) => {
            let positive: Vec<Value> = i.positive_elements_or_object(db).map(|t| tree(db, model, t, open)).collect();
            let negative: Vec<Value> = i.iter_negative(db).map(|t| tree(db, model, t, open)).collect();
            json!({"intersection": positive, "negative": negative})
        }
        Type::TypeVar(t) => json!({"typevar": t.typevar(db).name(db).as_str()}),
        Type::TypedDict(t) => match t.defining_class().and_then(|c| remember_class(db, c.class_literal(db))) {
            Some(name) => json!({"typed_dict": name}),
            None => json!({"other": variant_name(&ty)}),
        },
        Type::TypeAlias(a) => {
            let name = alias_name(db, a);
            if open.contains(&a) {
                return json!({"alias": name});
            }
            let mut inner = open.to_vec();
            inner.push(a);
            json!({"alias": name, "value": tree(db, model, a.value_type(db), &inner)})
        }
        _ => json!({"other": variant_name(&ty)}),
    }
}

/// 別名の完全な名前（定義したモジュール・外のクラスや関数の名前・別名の名前）。
fn alias_name<'db>(db: &'db ProjectDatabase, alias: TypeAliasType<'db>) -> String {
    let definition = alias.definition(db);
    format!(
        "{}.{}{}",
        module_name(db, definition.scope(db).program_file(db)),
        inner_prefix(db, definition.scope(db)),
        alias.name(db)
    )
}

/// 呼べるものの型。引数は、宣言が 1 つで標準の引数の並びのときだけ書き、ほかは `null`（戻り値は、宣言の戻り値の共用型）。
fn callable<'db>(
    db: &'db ProjectDatabase,
    model: &SemanticModel<'db>,
    callable: CallableType<'db>,
    open: &[TypeAliasType<'db>],
) -> Value {
    let signatures: Vec<&Signature<'db>> = callable.signatures(db).iter().collect();
    match signatures.as_slice() {
        [signature] => {
            let parameters = match signature.parameters().kind() {
                ParametersKind::Standard => Value::Array(
                    signature
                        .parameters()
                        .as_slice()
                        .iter()
                        .map(|p| tree(db, model, parameter_type(db, p), open))
                        .collect(),
                ),
                _ => Value::Null,
            };
            json!({"callable": {"parameters": parameters, "result": tree(db, model, signature.return_ty, open)}})
        }
        _ => {
            let results: Vec<Value> = signatures.iter().map(|s| tree(db, model, s.return_ty, open)).collect();
            json!({"callable": {"parameters": null, "result": {"union": results}}})
        }
    }
}

/// プロトコルのインスタンス。クラスから作った物は、そのクラスの名前と引数に `protocol: true` を足す。
/// Why not: 合成のプロトコルは名前の出どころが無く、materialize 中の物は ty が検査の途中に作る形なので、どちらも `other` に残す。
fn protocol<'db>(
    db: &'db ProjectDatabase,
    model: &SemanticModel<'db>,
    instance: ProtocolInstanceType<'db>,
    open: &[TypeAliasType<'db>],
) -> Value {
    if instance.materialization_kind(db).is_some() {
        return json!({"other": "ProtocolInstance"});
    }
    let Some(class) = instance.class_origin(db).map(|class| *class) else {
        return json!({"other": "SyntheticProtocol"});
    };
    let mut value = instance_of(db, model, class, open);
    if let Some(object) = value.as_object_mut().filter(|object| object.contains_key("class")) {
        object.insert("protocol".to_string(), json!(true));
    }
    value
}

/// インスタンスの型（`NoneType` は `none`、タプルは `builtins.tuple` と要素・型の引数）。
fn nominal<'db>(
    db: &'db ProjectDatabase,
    model: &SemanticModel<'db>,
    instance: NominalInstanceType<'db>,
    open: &[TypeAliasType<'db>],
) -> Value {
    if instance.known_class(db) == Some(KnownClass::NoneType) {
        return json!({"none": true});
    }
    let env = model.program_environment();
    if instance.known_class(db) == Some(KnownClass::Tuple)
        && let Some(spec) = instance.tuple_spec(db, &env)
    {
        // 要素の数によらず `builtins.tuple` と書くので、そのクラスを書き留める
        remember_class(db, instance.class(db, &env).class_literal(db));
        return match spec.as_fixed_length() {
            Some(_) => {
                let elements: Vec<Value> = spec.fixed_elements().map(|t| tree(db, model, *t, open)).collect();
                json!({"class": "builtins.tuple", "elements": elements})
            }
            None => {
                let element = spec.homogeneous_element_type(db, &env);
                json!({"class": "builtins.tuple", "args": [tree(db, model, element, open)]})
            }
        };
    }
    instance_of(db, model, instance.class(db, &env), open)
}

/// クラスのインスタンスの型（`{"class": 完全な名前, "args": 型の引数}`）。ty が作ったクラス（`type(...)` など）は、名前の出どころが無いので `other`。
fn instance_of<'db>(
    db: &'db ProjectDatabase,
    model: &SemanticModel<'db>,
    class: ClassType<'db>,
    open: &[TypeAliasType<'db>],
) -> Value {
    let Some(name) = remember_class(db, class.class_literal(db)) else {
        return json!({"other": "DynamicClass"});
    };
    let args: Vec<Value> = match class {
        ClassType::NonGeneric(_) => Vec::new(),
        ClassType::Generic(alias) => {
            alias.specialization(db).types(db).iter().map(|t| tree(db, model, *t, open)).collect()
        }
    };
    json!({"class": name, "args": args})
}

fn literal<'db>(db: &'db ProjectDatabase, model: &SemanticModel<'db>, literal: LiteralValueType<'db>) -> Value {
    match literal.kind() {
        LiteralValueTypeKind::Int(i) => {
            remember_known(db, model, KnownClass::Int);
            json!({"literal": {"kind": "int", "value": i.as_i64(), "class": "builtins.int"}})
        }
        LiteralValueTypeKind::Bool(b) => {
            remember_known(db, model, KnownClass::Bool);
            json!({"literal": {"kind": "bool", "value": b, "class": "builtins.bool"}})
        }
        LiteralValueTypeKind::String(s) => {
            remember_known(db, model, KnownClass::Str);
            json!({"literal": {"kind": "str", "value": s.value(db), "class": "builtins.str"}})
        }
        LiteralValueTypeKind::Bytes(b) => {
            remember_known(db, model, KnownClass::Bytes);
            json!({"literal": {"kind": "bytes", "value": b.value(db), "class": "builtins.bytes"}})
        }
        LiteralValueTypeKind::Enum(e) => match remember_class(db, e.enum_class(db)) {
            Some(class) => json!({"literal": {"kind": "enum", "value": e.name(db).as_str(), "class": class}}),
            None => json!({"other": "DynamicEnum"}),
        },
        LiteralValueTypeKind::LiteralString => {
            remember_known(db, model, KnownClass::Str);
            json!({"class": "builtins.str", "args": [], "literal_string": true})
        }
    }
}

/// 組み込みのクラス（`int`・`str` など）を書き留める。木は名前を文字列で書くので、ty の定義のクラスを引いておく。
fn remember_known<'db>(db: &'db ProjectDatabase, model: &SemanticModel<'db>, known: KnownClass) {
    let env = model.program_environment();
    if let Type::NominalInstance(instance) = known.to_instance(db, &env) {
        remember_class(db, instance.class(db, &env).class_literal(db));
    }
}

/// 新しい型（`NewType`）の MRO。ty は `NewType` を基底の型の下位として扱うので、基底のクラスと、その MRO を並べる。
/// Why not: `NewType` は ty の中にクラスの値を持たないので、クラスの MRO を引けない。基底の MRO で代える。
fn remember_newtype<'db>(db: &'db ProjectDatabase, model: &SemanticModel<'db>, name: &str, base: Type<'db>) {
    let mut bases = Vec::new();
    if let Type::NominalInstance(instance) = base {
        let env = model.program_environment();
        let class = instance.class(db, &env).class_literal(db);
        bases.extend(class_full_name(db, class));
        bases.extend(mro_names(db, class));
    }
    bases.retain(|base| base != "builtins.object");
    CLASS_MRO.with(|mro| {
        mro.borrow_mut().entry(name.to_owned()).or_insert(bases);
    });
}

/// クラスを木に出すとき、その完全な名前を返し、MRO を書き留める（名前の無い・ty が作ったクラスは `None`）。
fn remember_class<'db>(db: &'db ProjectDatabase, class: ClassLiteral<'db>) -> Option<String> {
    let name = class_full_name(db, class)?;
    CLASS_MRO.with(|mro| {
        mro.borrow_mut().entry(name.clone()).or_insert_with(|| mro_names(db, class));
    });
    Some(name)
}

/// クラスの MRO の完全な名前。ty の MRO の順で、自分（最初の要素）と `builtins.object` と、名前の無い基底は除く。
fn mro_names<'db>(db: &'db ProjectDatabase, class: ClassLiteral<'db>) -> Vec<String> {
    class
        .iter_mro(db)
        .skip(1)
        .filter_map(|base| base.into_class())
        .filter_map(|base| class_full_name(db, base.class_literal(db)))
        .filter(|name| name != "builtins.object")
        .collect()
}

/// `Any`・`Unknown` などの動的な型の名前。
fn dynamic_name(d: DynamicType<'_>) -> &'static str {
    match d {
        DynamicType::Any => "any",
        DynamicType::Unknown => "unknown",
        DynamicType::UnknownGeneric(_) => "UnknownGeneric",
        DynamicType::UnspecializedTypeVar => "UnspecializedTypeVar",
        DynamicType::UnknownLambdaParameter => "UnknownLambdaParameter",
        DynamicType::InvalidConcatenateUnknown => "InvalidConcatenateUnknown",
        DynamicType::AmbiguousOverload => "AmbiguousOverload",
        DynamicType::Todo(_) => "Todo",
    }
}

/// 関数の完全な名前（定義したモジュール・外のクラスや関数の名前・関数の名前）。
fn function_name<'db>(db: &'db ProjectDatabase, function: FunctionType<'db>) -> String {
    defined_name(db, function.definition(db).scope(db), function.name(db).as_str())
}

/// スコープの中で定義した名前の完全な名前（定義したモジュール・外のクラスや関数の名前・名前）。
fn defined_name(db: &ProjectDatabase, scope: ScopeId<'_>, name: &str) -> String {
    format!("{}.{}{}", module_name(db, scope.program_file(db)), inner_prefix(db, scope), name)
}

/// クラスの完全な名前。ty が作ったクラス（`type(...)`・namedtuple など）は定義の文が無いので `None`。
fn class_full_name<'db>(db: &'db ProjectDatabase, class: ClassLiteral<'db>) -> Option<String> {
    let ClassLiteral::Static(class) = class else {
        return None;
    };
    let body = class.body_scope(db);
    Some(format!("{}.{}", module_name(db, body.program_file(db)), qualified_name(db, body)))
}

/// モジュールの完全な名前（ty のモジュールの解決が答える名前）。解決できないファイルは、ファイルの場所を書く。
fn module_name(db: &ProjectDatabase, file: ProgramFile<'_>) -> String {
    match file_to_module(db, file.resolver_file(db)) {
        Some(module) => module.name(db).to_string(),
        None => file.python_file(db).file(db).path(db).to_string(),
    }
}

fn scope_name(db: &ProjectDatabase, scope: ScopeId<'_>) -> String {
    let module = parsed_module(db, scope.program_file(db).python_file(db)).load(db);
    scope.name(db, &module).to_string()
}

/// 外のスコープの名前の前置き（クラスは `C.`、関数は `f.<locals>.`。モジュールは空）。
fn outer_prefix(db: &ProjectDatabase, scope: ScopeId<'_>) -> String {
    let Some(parent) = scope.scope(db).parent() else {
        return String::new();
    };
    inner_prefix(db, semantic_index(db, scope.program_file(db)).scope_id(parent))
}

/// スコープの中に書いた名前の前置き。
fn inner_prefix(db: &ProjectDatabase, scope: ScopeId<'_>) -> String {
    let outer = outer_prefix(db, scope);
    match scope.node(db) {
        NodeWithScopeKind::Class(_) => format!("{outer}{}.", scope_name(db, scope)),
        NodeWithScopeKind::Function(_) => format!("{outer}{}.<locals>.", scope_name(db, scope)),
        _ => outer,
    }
}

/// 関数・クラスの qualname（モジュールの中の名前。クラスの中は `C.m`、関数の中は `f.<locals>.g`）。
fn qualified_name(db: &ProjectDatabase, scope: ScopeId<'_>) -> String {
    format!("{}{}", outer_prefix(db, scope), scope_name(db, scope))
}

/// 式を、ファイルの中の順に全部集める（lambda・内包表記の中も入る）。
#[derive(Default)]
struct Exprs<'a> {
    found: Vec<&'a Expr>,
}

impl<'a> SourceOrderVisitor<'a> for Exprs<'a> {
    fn visit_expr(&mut self, expr: &'a Expr) {
        self.found.push(expr);
        walk_expr(self, expr);
    }
}

/// ty の型の enum の variant の名前（表示用の字でなく、構造の名前）。
fn variant_name(ty: &Type<'_>) -> &'static str {
    match ty {
        Type::Dynamic(_) => "Dynamic",
        Type::Divergent(_) => "Divergent",
        Type::Recursive(_) => "Recursive",
        Type::RecursiveVar(_) => "RecursiveVar",
        Type::Never => "Never",
        Type::FunctionLiteral(_) => "FunctionLiteral",
        Type::BoundMethod(_) => "BoundMethod",
        Type::KnownBoundMethod(_) => "KnownBoundMethod",
        Type::WrapperDescriptor(_) => "WrapperDescriptor",
        Type::DataclassDecorator(_) => "DataclassDecorator",
        Type::DataclassTransformer(_) => "DataclassTransformer",
        Type::Callable(_) => "Callable",
        Type::ModuleLiteral(_) => "ModuleLiteral",
        Type::ClassLiteral(_) => "ClassLiteral",
        Type::GenericAlias(_) => "GenericAlias",
        Type::SubclassOf(_) => "SubclassOf",
        Type::NominalInstance(_) => "NominalInstance",
        Type::ProtocolInstance(_) => "ProtocolInstance",
        Type::SpecialForm(_) => "SpecialForm",
        Type::KnownInstance(_) => "KnownInstance",
        Type::PropertyInstance(_) => "PropertyInstance",
        Type::SlotDescriptor(_) => "SlotDescriptor",
        Type::Union(_) => "Union",
        Type::Intersection(_) => "Intersection",
        Type::EnumComplement(_) => "EnumComplement",
        Type::AlwaysTruthy => "AlwaysTruthy",
        Type::AlwaysFalsy => "AlwaysFalsy",
        Type::LiteralValue(_) => "LiteralValue",
        Type::TypeVar(_) => "TypeVar",
        Type::BoundSuper(_) => "BoundSuper",
        Type::TypeIs(_) => "TypeIs",
        Type::TypeGuard(_) => "TypeGuard",
        Type::TypeForm(_) => "TypeForm",
        Type::TypedDict(_) => "TypedDict",
        Type::TypeAlias(_) => "TypeAlias",
        Type::NewTypeInstance(_) => "NewTypeInstance",
    }
}
