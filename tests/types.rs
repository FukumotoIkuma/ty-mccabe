//! ty-types の JSON が、型の木（docs/design.md の 10）の形で、ty の答えを構造のまま出すこと。テストの名前が保証する中身。

use std::path::Path;
use std::process::{Command, Output};

use serde_json::{Value, json};

const BUILTINS: &str = "\
def f(a: int, b: str) -> bool:
    return True


def g(a: list[int], d: dict[str, float]) -> tuple[int, str]:
    return (1, 'x')
";

const UNIONS: &str = "\
from typing import Optional


def u(a: int | str, b: Optional[int]) -> None:
    pass
";

/// 外のモジュール（ここでは同じプロジェクトの、調べる引数に渡さないファイル）のジェネリックのクラス
const ORM: &str = "\
from typing import Generic, TypeVar

T = TypeVar('T')


class Mapped(Generic[T]):
    pass
";

const EXTERNAL_GENERIC: &str = "\
from pkg.orm import Mapped


class Row:
    value: Mapped[int]


def read(row: Mapped[str]) -> Mapped[int]:
    return row  # type: ignore
";

const UNANNOTATED: &str = "\
def h(a, b=1):
    return a
";

const FIELDS: &str = "\
class C:
    x: int
    y = 1

    def m(self) -> None:
        pass
";

const INHERITED: &str = "\
from typing import Generic, TypeVar

T = TypeVar('T')


class Base(Generic[T]):
    shared: int
    value: T


class Child(Base[str]):
    own: bool
";

/// 菱形の継承。Left と Right が同じ名前 x を宣言する（MRO で先の Left の 1 件だけ入る）
const DIAMOND: &str = "\
class Top:
    x: int


class Left(Top):
    x: str


class Right(Top):
    x: bytes


class Bottom(Left, Right):
    pass
";

const BASE_ONLY: &str = "\
class Base:
    name: str
";

const DERIVED: &str = "\
from pkg.base import Base


class D(Base):
    pass
";

const NESTED: &str = "\
class Outer:
    def method(self) -> None:
        pass


def outer() -> None:
    def inner(y: int) -> int:
        return y
";

const LITERAL_STRING: &str = "\
from typing import LiteralString


def s(a: LiteralString) -> None:
    pass
";

const NEW_TYPE: &str = "\
from typing import NewType


UserId = NewType('UserId', int)


def f(u: UserId) -> None:
    pass
";

const TYPE_OF_TYPEVAR: &str = "\
from typing import TypeVar


T = TypeVar('T')


def f(a: type[T]) -> None:
    pass
";

const TYPE_OF_ANY: &str = "\
from typing import Any


def f(a: type[Any]) -> None:
    pass
";

const PROTOCOL: &str = "\
from typing import Protocol


class P(Protocol):
    def m(self) -> int: ...


def f(p: P) -> None:
    pass
";

const MEMBERS: &str = "\
class C:
    @property
    def p(self) -> int:
        return 1

    def m(self) -> int:
        return 1


def use(c: C) -> None:
    bound = c.m
    prop = C.p
";

const TRUTHINESS: &str = "\
def f(x: object) -> None:
    if x:
        a = x
    if not x:
        b = x
";

const OVERLOADS: &str = "\
from typing import overload


@overload
def ov(x: int) -> int: ...
@overload
def ov(x: str) -> str: ...
def ov(x: int | str) -> int | str:
    return x
";

const ASYNC: &str = "\
async def a() -> None:
    pass


def b() -> None:
    pass
";

const BROKEN: &str = "def f(:\n    pass\n";

fn project(files: &[(&str, &str)]) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    for (path, text) in files {
        let path = dir.path().join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    dir
}

fn run(cwd: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_ty-types")).current_dir(cwd).args(args).output().unwrap()
}

/// `--expressions` で `file` の `positions`（バイト位置の組）の式だけを聞いて回す。JSON は cwd の `exprs.json` に書く。
fn run_expressions(cwd: &Path, file: &str, positions: &[(usize, usize)]) -> Output {
    let positions: Vec<[usize; 2]> = positions.iter().map(|&(start, end)| [start, end]).collect();
    std::fs::write(cwd.join("exprs.json"), json!({file: positions}).to_string()).unwrap();
    run(cwd, &["--expressions", "exprs.json", file])
}

/// 出した JSON の、ファイルの中身（`files` の下の、ファイルの名前のもの）。
fn file_json(out: &Output, name: &str) -> Value {
    assert_eq!(out.status.code(), Some(0), "{}", String::from_utf8_lossy(&out.stderr));
    let all: Value = serde_json::from_slice(&out.stdout).unwrap();
    all["files"][name].clone()
}

/// 関数の引数の型（名前で引く）。
fn parameter_type<'a>(function: &'a Value, name: &str) -> &'a Value {
    let parameter = function["parameters"].as_array().unwrap().iter().find(|p| p["name"] == name);
    &parameter.unwrap_or_else(|| panic!("引数 {name} が無い: {function}"))["type"]
}

#[test]
fn builtin_types_are_named_by_their_definition() {
    let dir = project(&[("pkg/__init__.py", ""), ("pkg/a.py", BUILTINS)]);
    let out = run(dir.path(), &["pkg/a.py"]);
    let file = file_json(&out, "pkg/a.py");
    let f = &file["functions"]["f"];
    assert_eq!(parameter_type(f, "a"), &json!({"class": "builtins.int", "args": []}));
    assert_eq!(parameter_type(f, "b"), &json!({"class": "builtins.str", "args": []}));
    assert_eq!(f["result"], json!({"class": "builtins.bool", "args": []}));
}

#[test]
fn generic_arguments_are_nested() {
    let dir = project(&[("pkg/__init__.py", ""), ("pkg/a.py", BUILTINS)]);
    let out = run(dir.path(), &["pkg/a.py"]);
    let g = &file_json(&out, "pkg/a.py")["functions"]["g"];
    assert_eq!(
        parameter_type(g, "a"),
        &json!({"class": "builtins.list", "args": [{"class": "builtins.int", "args": []}]})
    );
    // float の注釈は、ty では int を含む共用型（数の昇格）
    assert_eq!(
        parameter_type(g, "d"),
        &json!({"class": "builtins.dict", "args": [
            {"class": "builtins.str", "args": []},
            {"union": [
                {"class": "builtins.int", "args": []},
                {"class": "builtins.float", "args": []}
            ]}
        ]})
    );
    // 長さの決まったタプルは elements で書く
    assert_eq!(
        g["result"],
        json!({"class": "builtins.tuple", "elements": [
            {"class": "builtins.int", "args": []},
            {"class": "builtins.str", "args": []}
        ]})
    );
}

#[test]
fn union_and_optional_are_union_nodes() {
    let dir = project(&[("pkg/__init__.py", ""), ("pkg/a.py", UNIONS)]);
    let out = run(dir.path(), &["pkg/a.py"]);
    let u = &file_json(&out, "pkg/a.py")["functions"]["u"];
    assert_eq!(
        parameter_type(u, "a"),
        &json!({"union": [{"class": "builtins.int", "args": []}, {"class": "builtins.str", "args": []}]})
    );
    // Optional[int] は int と None の共用型。None は `none` で書く
    assert_eq!(parameter_type(u, "b"), &json!({"union": [{"class": "builtins.int", "args": []}, {"none": true}]}));
    assert_eq!(u["result"], json!({"none": true}));
}

#[test]
fn generic_class_from_another_module_keeps_its_name_and_arguments() {
    let dir = project(&[("pkg/__init__.py", ""), ("pkg/orm.py", ORM), ("pkg/m.py", EXTERNAL_GENERIC)]);
    // 調べるのは pkg/m.py だけ。Mapped は pkg/orm.py（引数に渡さない）で定義する
    let out = run(dir.path(), &["pkg/m.py"]);
    let file = file_json(&out, "pkg/m.py");
    let mapped_int = json!({"class": "pkg.orm.Mapped", "args": [{"class": "builtins.int", "args": []}]});
    assert_eq!(file["classes"]["Row"]["fields"], json!([{"name": "value", "owner": "pkg.m.Row", "type": mapped_int}]));
    assert_eq!(
        parameter_type(&file["functions"]["read"], "row"),
        &json!({"class": "pkg.orm.Mapped", "args": [{"class": "builtins.str", "args": []}]})
    );
    assert_eq!(file["functions"]["read"]["result"], mapped_int);
}

#[test]
fn unannotated_parameters_have_the_type_ty_decided() {
    let dir = project(&[("pkg/__init__.py", ""), ("pkg/a.py", UNANNOTATED)]);
    let out = run(dir.path(), &["pkg/a.py"]);
    let h = &file_json(&out, "pkg/a.py")["functions"]["h"];
    // 注釈も既定値も無い引数は Unknown
    assert_eq!(parameter_type(h, "a"), &json!({"dynamic": "unknown"}));
    // 既定値 1 からの型は、ty が本体で決めた型（Unknown と、既定値の int の 1）
    let b = parameter_type(h, "b");
    assert_eq!(b["union"][1]["literal"], json!({"kind": "int", "value": 1, "class": "builtins.int"}), "{b}");
}

#[test]
fn class_fields_are_the_annotated_names_of_the_class_body() {
    let dir = project(&[("pkg/__init__.py", ""), ("pkg/a.py", FIELDS)]);
    let out = run(dir.path(), &["pkg/a.py"]);
    let file = file_json(&out, "pkg/a.py");
    // 注釈のある名前だけ。注釈の無い代入（y）と、関数（m）は入らない
    assert_eq!(
        file["classes"]["C"]["fields"],
        json!([{"name": "x", "owner": "pkg.a.C", "type": {"class": "builtins.int", "args": []}}])
    );
}

#[test]
fn inherited_fields_follow_the_class_and_name_their_owner() {
    let dir = project(&[("pkg/__init__.py", ""), ("pkg/a.py", INHERITED)]);
    let out = run(dir.path(), &["pkg/a.py"]);
    let fields = &file_json(&out, "pkg/a.py")["classes"]["Child"]["fields"];
    // 自分の欄が先（本体の順）、続けて基底の欄（本体の順）。object の欄（__doc__ など）は入らない
    // Base[str] の T は str に当たる（ty がクラスのメンバーとして答える型）
    assert_eq!(
        fields,
        &json!([
            {"name": "own", "owner": "pkg.a.Child", "type": {"class": "builtins.bool", "args": []}},
            {"name": "shared", "owner": "pkg.a.Base", "type": {"class": "builtins.int", "args": []}},
            {"name": "value", "owner": "pkg.a.Base", "type": {"class": "builtins.str", "args": []}}
        ])
    );
}

#[test]
fn same_name_declared_by_several_classes_is_the_one_first_in_the_mro() {
    let dir = project(&[("pkg/__init__.py", ""), ("pkg/a.py", DIAMOND)]);
    let out = run(dir.path(), &["pkg/a.py"]);
    // MRO は Bottom, Left, Right, Top。x は Left の宣言（str）の 1 件だけ
    assert_eq!(
        file_json(&out, "pkg/a.py")["classes"]["Bottom"]["fields"],
        json!([{"name": "x", "owner": "pkg.a.Left", "type": {"class": "builtins.str", "args": []}}])
    );
}

#[test]
fn inherited_field_from_another_module_names_the_module_that_declares_it() {
    let dir = project(&[("pkg/__init__.py", ""), ("pkg/base.py", BASE_ONLY), ("pkg/a.py", DERIVED)]);
    let out = run(dir.path(), &["pkg/a.py"]);
    assert_eq!(
        file_json(&out, "pkg/a.py")["classes"]["D"]["fields"],
        json!([{"name": "name", "owner": "pkg.base.Base", "type": {"class": "builtins.str", "args": []}}])
    );
}

#[test]
fn expressions_are_left_out_unless_asked_for() {
    let dir = project(&[("pkg/__init__.py", ""), ("pkg/a.py", BUILTINS)]);
    let out = run(dir.path(), &["pkg/a.py"]);
    assert!(file_json(&out, "pkg/a.py").get("expressions").is_none());
}

#[test]
fn expressions_carry_byte_offsets_and_types_of_the_asked_positions_only() {
    let dir = project(&[("pkg/__init__.py", ""), ("pkg/a.py", BUILTINS)]);
    // `return True` の True（リテラルの bool）
    let start = BUILTINS.find("True\n").unwrap();
    let out = run_expressions(dir.path(), "pkg/a.py", &[(start, start + 4)]);
    let expressions = file_json(&out, "pkg/a.py")["expressions"].clone();
    assert_eq!(
        expressions,
        json!([{"start": start, "end": start + 4, "type": {"literal": {"kind": "bool", "value": true, "class": "builtins.bool"}}}])
    );
}

#[test]
fn positions_that_match_no_expression_are_left_out() {
    let dir = project(&[("pkg/__init__.py", ""), ("pkg/a.py", BUILTINS)]);
    let start = BUILTINS.find("True\n").unwrap();
    // 4 バイトの True と、その途中で切れた 2 バイトの位置
    let out = run_expressions(dir.path(), "pkg/a.py", &[(start, start + 4), (start, start + 2)]);
    let expressions = file_json(&out, "pkg/a.py")["expressions"].clone();
    assert_eq!(expressions.as_array().unwrap().len(), 1, "{expressions}");
    assert_eq!(expressions[0]["end"], start + 4);
}

const CALLS: &str = "\
from typing import overload


@overload
def pick(x: int) -> int: ...
@overload
def pick(x: str, y: int = 0) -> str: ...
def pick(x, y=0):
    return x


def first[T](xs: list[T]) -> T:
    return xs[0]


a = pick(\"s\")
b = first([1])
c = [1]
c.append(2)
";

/// 出した JSON の、ソースの `text` の呼び出しの式に ty が当てた引数。
fn call_parameters(source: &str, file: &str, text: &str) -> Value {
    let dir = project(&[("pkg/__init__.py", ""), (file, source)]);
    let start = source.find(text).unwrap();
    let out = run_expressions(dir.path(), file, &[(start, start + text.len())]);
    let expressions = file_json(&out, file)["expressions"].clone();
    expressions[0]["call"]["parameters"].clone()
}

#[test]
fn call_carries_the_overload_chosen_by_the_argument_types() {
    assert_eq!(
        call_parameters(CALLS, "pkg/a.py", "pick(\"s\")"),
        json!([
            {"name": "x", "kind": "positional_or_keyword", "has_default": false, "type": {"class": "builtins.str", "args": []}},
            {"name": "y", "kind": "positional_or_keyword", "has_default": true, "type": {"class": "builtins.int", "args": []}},
        ])
    );
}

#[test]
fn call_parameters_have_the_type_variables_this_call_decides() {
    assert_eq!(
        call_parameters(CALLS, "pkg/a.py", "first([1])"),
        json!([{
            "name": "xs",
            "kind": "positional_or_keyword",
            "has_default": false,
            "type": {"class": "builtins.list", "args": [{"class": "builtins.int", "args": []}]},
        }])
    );
}

#[test]
fn method_call_from_a_receiver_leaves_out_self() {
    let parameters = call_parameters(CALLS, "pkg/a.py", "c.append(2)");
    assert_eq!(parameters.as_array().unwrap().len(), 1, "{parameters}");
    assert_eq!(parameters[0]["type"], json!({"class": "builtins.int", "args": []}));
}

#[test]
fn function_and_class_names_follow_the_scope_they_are_written_in() {
    let dir = project(&[("pkg/__init__.py", ""), ("pkg/a.py", NESTED)]);
    let out = run(dir.path(), &["pkg/a.py"]);
    let file = file_json(&out, "pkg/a.py");
    assert!(file["functions"].get("Outer.method").is_some(), "{file}");
    // 関数の中の関数は `<locals>` を挟む
    assert!(file["functions"].get("outer.<locals>.inner").is_some(), "{file}");
    assert_eq!(
        parameter_type(&file["functions"]["outer.<locals>.inner"], "y"),
        &json!({"class": "builtins.int", "args": []})
    );
}

#[test]
fn syntax_error_stops_with_exit_two() {
    let dir = project(&[("pkg/__init__.py", ""), ("pkg/a.py", "def f(:\n    pass\n")]);
    let out = run(dir.path(), &["pkg/a.py"]);
    assert_eq!(out.status.code(), Some(2), "{}", String::from_utf8_lossy(&out.stderr));
    assert!(out.stdout.is_empty());
}

/// 出した JSON の式のうち、ソースの `start` から `len` バイトのもの（式の型）。
fn expression_type(file: &Value, start: usize, len: usize) -> &Value {
    let found = file["expressions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["start"] == start && e["end"] == start + len)
        .unwrap_or_else(|| panic!("式 {start}..{} が無い: {file}", start + len));
    &found["type"]
}

#[test]
fn literal_string_is_str_with_the_literal_string_flag() {
    let dir = project(&[("pkg/__init__.py", ""), ("pkg/a.py", LITERAL_STRING)]);
    let out = run(dir.path(), &["pkg/a.py"]);
    let s = &file_json(&out, "pkg/a.py")["functions"]["s"];
    assert_eq!(parameter_type(s, "a"), &json!({"class": "builtins.str", "args": [], "literal_string": true}));
}

#[test]
fn newtype_is_named_by_its_definition_and_keeps_its_base() {
    let dir = project(&[("pkg/__init__.py", ""), ("pkg/a.py", NEW_TYPE)]);
    let out = run(dir.path(), &["pkg/a.py"]);
    let f = &file_json(&out, "pkg/a.py")["functions"]["f"];
    assert_eq!(
        parameter_type(f, "u"),
        &json!({"newtype": "pkg.a.UserId", "base": {"class": "builtins.int", "args": []}})
    );
}

#[test]
fn type_of_a_typevar_names_the_typevar() {
    let dir = project(&[("pkg/__init__.py", ""), ("pkg/a.py", TYPE_OF_TYPEVAR)]);
    let out = run(dir.path(), &["pkg/a.py"]);
    let f = &file_json(&out, "pkg/a.py")["functions"]["f"];
    assert_eq!(parameter_type(f, "a"), &json!({"type_of": {"typevar": "T"}}));
}

#[test]
fn type_of_any_names_the_dynamic_type() {
    let dir = project(&[("pkg/__init__.py", ""), ("pkg/a.py", TYPE_OF_ANY)]);
    let out = run(dir.path(), &["pkg/a.py"]);
    let f = &file_json(&out, "pkg/a.py")["functions"]["f"];
    assert_eq!(parameter_type(f, "a"), &json!({"type_of": {"dynamic": "any"}}));
}

#[test]
fn protocol_instance_is_its_class_with_the_protocol_flag() {
    let dir = project(&[("pkg/__init__.py", ""), ("pkg/a.py", PROTOCOL)]);
    let out = run(dir.path(), &["pkg/a.py"]);
    let f = &file_json(&out, "pkg/a.py")["functions"]["f"];
    assert_eq!(parameter_type(f, "p"), &json!({"class": "pkg.a.P", "args": [], "protocol": true}));
}

#[test]
fn bound_method_names_its_function_and_its_receiver() {
    let dir = project(&[("pkg/__init__.py", ""), ("pkg/a.py", MEMBERS)]);
    let start = MEMBERS.find("c.m").unwrap();
    let out = run_expressions(dir.path(), "pkg/a.py", &[(start, start + 3)]);
    let file = file_json(&out, "pkg/a.py");
    assert_eq!(
        expression_type(&file, start, 3),
        &json!({"bound_method": {"function": "pkg.a.C.m", "self": {"class": "pkg.a.C", "args": []}}})
    );
}

#[test]
fn property_read_on_the_class_names_its_getter() {
    let dir = project(&[("pkg/__init__.py", ""), ("pkg/a.py", MEMBERS)]);
    let start = MEMBERS.find("C.p").unwrap();
    let out = run_expressions(dir.path(), "pkg/a.py", &[(start, start + 3)]);
    let file = file_json(&out, "pkg/a.py");
    assert_eq!(expression_type(&file, start, 3), &json!({"property": {"getter": {"function": "pkg.a.C.p"}}}));
}

#[test]
fn decorators_are_the_types_of_the_decorator_expressions_in_order() {
    let dir = project(&[("pkg/__init__.py", ""), ("pkg/a.py", MEMBERS)]);
    let out = run(dir.path(), &["pkg/a.py"]);
    let functions = &file_json(&out, "pkg/a.py")["functions"];
    assert_eq!(functions["C.p"]["decorators"], json!([{"type_of": {"class": "builtins.property", "args": []}}]));
    assert_eq!(functions["C.m"]["decorators"], json!([]));
}

#[test]
fn narrowing_by_truthiness_gives_the_falsy_and_truthy_markers() {
    let dir = project(&[("pkg/__init__.py", ""), ("pkg/a.py", TRUTHINESS)]);
    // `if x:` の中の x は、偽の値を除いた object
    let truthy_branch = TRUTHINESS.find("a = x").unwrap() + "a = ".len();
    // `if not x:` の中の x は、真の値を除いた object
    let falsy_branch = TRUTHINESS.find("b = x").unwrap() + "b = ".len();
    let out = run_expressions(
        dir.path(),
        "pkg/a.py",
        &[(truthy_branch, truthy_branch + 1), (falsy_branch, falsy_branch + 1)],
    );
    let file = file_json(&out, "pkg/a.py");
    assert_eq!(
        expression_type(&file, truthy_branch, 1),
        &json!({"intersection": [{"class": "builtins.object", "args": []}], "negative": [{"truthiness": "falsy"}]})
    );
    assert_eq!(
        expression_type(&file, falsy_branch, 1),
        &json!({"intersection": [{"class": "builtins.object", "args": []}], "negative": [{"truthiness": "truthy"}]})
    );
}

#[test]
fn is_async_is_true_only_for_async_def() {
    let dir = project(&[("pkg/__init__.py", ""), ("pkg/a.py", ASYNC)]);
    let out = run(dir.path(), &["pkg/a.py"]);
    let functions = &file_json(&out, "pkg/a.py")["functions"];
    assert_eq!(functions["a"]["is_async"], json!(true));
    assert_eq!(functions["b"]["is_async"], json!(false));
}

#[test]
fn overloads_are_the_overload_declarations_in_source_order() {
    let dir = project(&[("pkg/__init__.py", ""), ("pkg/a.py", OVERLOADS)]);
    let out = run(dir.path(), &["pkg/a.py"]);
    let ov = &file_json(&out, "pkg/a.py")["functions"]["ov"];
    let overloads = ov["overloads"].as_array().unwrap();
    assert_eq!(overloads.len(), 2, "{ov}");
    assert_eq!(parameter_type(&overloads[0], "x"), &json!({"class": "builtins.int", "args": []}));
    assert_eq!(overloads[0]["result"], json!({"class": "builtins.int", "args": []}));
    assert_eq!(parameter_type(&overloads[1], "x"), &json!({"class": "builtins.str", "args": []}));
    // 実装の宣言は、そのまま出す
    assert_eq!(ov["parameters"][0]["type"]["union"].as_array().unwrap().len(), 2, "{ov}");
}

#[test]
fn module_option_reads_a_project_module_and_leaves_out_expressions() {
    let dir = project(&[("pkg/__init__.py", ""), ("pkg/orm.py", ORM)]);
    let out = run(dir.path(), &["--module", "pkg.orm"]);
    assert_eq!(out.status.code(), Some(0), "{}", String::from_utf8_lossy(&out.stderr));
    let all: Value = serde_json::from_slice(&out.stdout).unwrap();
    let module = &all["modules"]["pkg.orm"];
    assert_eq!(module["file"], "pkg/orm.py");
    assert!(module["classes"].get("Mapped").is_some(), "{module}");
    assert!(module.get("expressions").is_none(), "{module}");
}

#[test]
fn module_option_reads_a_typeshed_module_and_reports_an_unknown_name_as_unresolved() {
    let dir = project(&[("pkg/__init__.py", "")]);
    let out = run(dir.path(), &["--module", "datetime", "--module", "no.such.module"]);
    assert_eq!(out.status.code(), Some(0), "{}", String::from_utf8_lossy(&out.stderr));
    let all: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert!(all["modules"]["datetime"]["classes"].get("date").is_some(), "{all}");
    assert_eq!(all["modules"]["no.such.module"], json!({"error": "unresolved"}));
}

#[test]
fn module_option_stops_with_exit_two_on_a_syntax_error_in_the_module() {
    let dir = project(&[("pkg/__init__.py", ""), ("pkg/bad.py", BROKEN)]);
    let out = run(dir.path(), &["--module", "pkg.bad"]);
    assert_eq!(out.status.code(), Some(2), "{}", String::from_utf8_lossy(&out.stderr));
    assert!(out.stdout.is_empty());
}

#[test]
fn module_option_without_a_name_is_a_usage_error() {
    let dir = project(&[("pkg/__init__.py", "")]);
    let out = run(dir.path(), &["pkg/__init__.py", "--module"]);
    assert_eq!(out.status.code(), Some(2), "{}", String::from_utf8_lossy(&out.stderr));
}

const SELF_ALIAS: &str = "\
type J = int | list[J] | dict[str, J]


def f(x: J) -> J:
    return x
";

const MUTUAL_ALIASES: &str = "\
type A = list[B]
type B = dict[str, A]


def g(a: A) -> A:
    return a
";

const SELF_REFERENCING_CLASS: &str = "\
class Node:
    children: list[\"Node\"]
";

#[test]
fn self_referential_alias_is_opened_once_and_named_inside_itself() {
    let dir = project(&[("pkg/__init__.py", ""), ("pkg/a.py", SELF_ALIAS)]);
    let out = run(dir.path(), &["pkg/a.py"]);
    let file = file_json(&out, "pkg/a.py");
    // 外側の J は値を開く。値の中の J は名前だけ（開き続けない）
    assert_eq!(
        parameter_type(&file["functions"]["f"], "x"),
        &json!({
            "alias": "pkg.a.J",
            "value": {"union": [
                {"class": "builtins.int", "args": []},
                {"class": "builtins.list", "args": [{"alias": "pkg.a.J"}]},
                {"class": "builtins.dict", "args": [{"class": "builtins.str", "args": []}, {"alias": "pkg.a.J"}]},
            ]}
        })
    );
}

#[test]
fn mutually_referencing_aliases_are_each_opened_once() {
    let dir = project(&[("pkg/__init__.py", ""), ("pkg/a.py", MUTUAL_ALIASES)]);
    let out = run(dir.path(), &["pkg/a.py"]);
    let file = file_json(&out, "pkg/a.py");
    // A の値の中で B を開き、B の値の中の A は名前だけ
    assert_eq!(
        parameter_type(&file["functions"]["g"], "a"),
        &json!({
            "alias": "pkg.a.A",
            "value": {"class": "builtins.list", "args": [{
                "alias": "pkg.a.B",
                "value": {"class": "builtins.dict", "args": [
                    {"class": "builtins.str", "args": []},
                    {"alias": "pkg.a.A"},
                ]},
            }]}
        })
    );
}

#[test]
fn class_that_takes_itself_as_a_type_argument_is_named_without_looping() {
    let dir = project(&[("pkg/__init__.py", ""), ("pkg/a.py", SELF_REFERENCING_CLASS)]);
    let out = run(dir.path(), &["pkg/a.py"]);
    let file = file_json(&out, "pkg/a.py");
    assert_eq!(
        file["classes"]["Node"]["fields"],
        json!([{
            "name": "children",
            "owner": "pkg.a.Node",
            "type": {"class": "builtins.list", "args": [{"class": "pkg.a.Node", "args": []}]}
        }])
    );
}

const CLASS_MRO_SOURCE: &str = "\
class Base:
    x: int


class Child(Base):
    pass


def view(d: dict[str, int]) -> None:
    v = d.values()
    print(v)
";

/// `CLASS_MRO_SOURCE` の `d.values()` の位置（dict_values の型を木に出すための式）。
fn values_call() -> (usize, usize) {
    let start = CLASS_MRO_SOURCE.find("d.values()").unwrap();
    (start, start + "d.values()".len())
}

/// 出した JSON の `class_mro`（トップレベルの、クラスの完全な名前から MRO の名前の並びへの対応）。
fn class_mro(out: &Output) -> Value {
    assert_eq!(out.status.code(), Some(0), "{}", String::from_utf8_lossy(&out.stderr));
    let all: Value = serde_json::from_slice(&out.stdout).unwrap();
    all["class_mro"].clone()
}

#[test]
fn mro_of_a_builtin_view_names_its_abc_bases_in_mro_order() {
    let dir = project(&[("pkg/__init__.py", ""), ("pkg/a.py", CLASS_MRO_SOURCE)]);
    let out = run_expressions(dir.path(), "pkg/a.py", &[values_call()]);
    // ty は ABC の基底を typing の名前で答える（collections.abc の名前ではない）
    assert_eq!(
        class_mro(&out)["_collections_abc.dict_values"],
        json!([
            "typing.ValuesView",
            "typing.MappingView",
            "typing.Sized",
            "typing.Collection",
            "typing.Iterable",
            "typing.Container",
        ])
    );
}

#[test]
fn mro_of_an_own_class_is_its_bases_without_itself_and_object() {
    let dir = project(&[("pkg/__init__.py", ""), ("pkg/a.py", CLASS_MRO_SOURCE)]);
    let out = run(dir.path(), &["pkg/a.py"]);
    let mro = class_mro(&out);
    assert_eq!(mro["pkg.a.Child"], json!(["pkg.a.Base"]));
    assert_eq!(mro["pkg.a.Base"], json!([]));
}

#[test]
fn classes_outside_the_tree_are_not_listed() {
    let dir = project(&[("pkg/__init__.py", ""), ("pkg/a.py", CLASS_MRO_SOURCE)]);
    let out = run_expressions(dir.path(), "pkg/a.py", &[values_call()]);
    let mro = class_mro(&out);
    // typing.Container は dict_values の MRO の中にだけ出る。木に出ていないので、キーには入らない
    assert!(mro["_collections_abc.dict_values"].as_array().unwrap().contains(&json!("typing.Container")));
    assert!(mro.get("typing.Container").is_none(), "{mro}");
}

#[test]
fn newtype_mro_is_its_base_and_the_base_mro() {
    let dir = project(&[("pkg/__init__.py", ""), ("pkg/a.py", NEW_TYPE)]);
    let out = run(dir.path(), &["pkg/a.py"]);
    assert_eq!(class_mro(&out)["pkg.a.UserId"], json!(["builtins.int"]));
}

const UNPACKED_KWARGS: &str = "\
from typing import TypedDict, Unpack


class TD(TypedDict):
    x: int
    y: str


def k(a: int, /, b: str = 'b', *args: int, c: bool, d: float = 1.0, **kw: Unpack[TD]) -> None:
    pass
";

#[test]
fn parameters_are_the_written_list_with_kinds_and_defaults() {
    let dir = project(&[("pkg/__init__.py", ""), ("pkg/a.py", UNPACKED_KWARGS)]);
    let out = run(dir.path(), &["pkg/a.py"]);
    let k = &file_json(&out, "pkg/a.py")["functions"]["k"];
    let params = k["parameters"].as_array().unwrap();
    let shape: Vec<(&str, &str, bool)> = params
        .iter()
        .map(|p| (p["name"].as_str().unwrap(), p["kind"].as_str().unwrap(), p["has_default"].as_bool().unwrap()))
        .collect();
    // 位置専用（/ の前）・普通・*args・キーワード専用（* の後）・**kw の順。TypedDict の鍵 x・y は並ばない
    assert_eq!(
        shape,
        vec![
            ("a", "positional_only", false),
            ("b", "positional_or_keyword", true),
            ("args", "var_positional", false),
            ("c", "keyword_only", false),
            ("d", "keyword_only", true),
            ("kw", "var_keyword", false),
        ],
        "{k}"
    );
}

#[test]
fn unpacked_typed_dict_kwargs_is_one_var_keyword_typed_as_the_typed_dict() {
    let dir = project(&[("pkg/__init__.py", ""), ("pkg/a.py", UNPACKED_KWARGS)]);
    let out = run(dir.path(), &["pkg/a.py"]);
    let k = &file_json(&out, "pkg/a.py")["functions"]["k"];
    let kw = k["parameters"].as_array().unwrap().last().unwrap();
    assert_eq!(kw["type"], json!({"typed_dict": "pkg.a.TD"}), "{k}");
}

#[test]
fn var_positional_type_is_the_element_type() {
    let dir = project(&[("pkg/__init__.py", ""), ("pkg/a.py", UNPACKED_KWARGS)]);
    let out = run(dir.path(), &["pkg/a.py"]);
    let k = &file_json(&out, "pkg/a.py")["functions"]["k"];
    assert_eq!(parameter_type(k, "args"), &json!({"class": "builtins.int", "args": []}));
}

const ONLY_SOURCE: &str = "\
class C:
    x: int


class D:
    y: str


def f(a: int) -> int:
    return a


def g(b: str) -> str:
    return b
";

/// `--only` の JSON を cwd の `only.json` に書いて、`args` を付けて走らせる。
fn run_only(cwd: &Path, only: Value, args: &[&str]) -> Output {
    std::fs::write(cwd.join("only.json"), only.to_string()).unwrap();
    let mut all = vec!["--only", "only.json"];
    all.extend_from_slice(args);
    run(cwd, &all)
}

/// 出した JSON の鍵（名前順）。
fn keys(map: &Value) -> Vec<&str> {
    map.as_object().unwrap().keys().map(String::as_str).collect()
}

#[test]
fn only_prints_just_the_named_functions_and_classes() {
    let dir = project(&[("pkg/__init__.py", ""), ("pkg/a.py", ONLY_SOURCE)]);
    let out = run_only(dir.path(), json!({"files": {"pkg/a.py": ["f", "C"]}}), &["pkg/a.py"]);
    let file = file_json(&out, "pkg/a.py");
    assert_eq!(keys(&file["functions"]), vec!["f"], "{file}");
    assert_eq!(keys(&file["classes"]), vec!["C"], "{file}");
}

#[test]
fn only_names_the_file_does_not_have_are_left_out() {
    let dir = project(&[("pkg/__init__.py", ""), ("pkg/a.py", ONLY_SOURCE)]);
    let out = run_only(dir.path(), json!({"files": {"pkg/a.py": ["nope", "f", "C.nope"]}}), &["pkg/a.py"]);
    let file = file_json(&out, "pkg/a.py");
    assert_eq!(keys(&file["functions"]), vec!["f"], "{file}");
    assert!(file["classes"].as_object().unwrap().is_empty(), "{file}");
}

#[test]
fn file_not_in_only_is_printed_in_full() {
    let dir = project(&[("pkg/__init__.py", ""), ("pkg/a.py", ONLY_SOURCE), ("pkg/b.py", ONLY_SOURCE)]);
    let out = run_only(dir.path(), json!({"files": {"pkg/a.py": ["f"]}}), &["pkg/a.py", "pkg/b.py"]);
    assert_eq!(keys(&file_json(&out, "pkg/a.py")["functions"]), vec!["f"]);
    assert_eq!(keys(&file_json(&out, "pkg/b.py")["functions"]), vec!["f", "g"]);
    assert_eq!(keys(&file_json(&out, "pkg/b.py")["classes"]), vec!["C", "D"]);
}

#[test]
fn only_applies_to_a_module_and_reads_it_without_a_file_argument() {
    let dir = project(&[("pkg/__init__.py", ""), ("pkg/a.py", ONLY_SOURCE)]);
    let out = run_only(dir.path(), json!({"modules": {"pkg.a": ["g"], "datetime": ["date"]}}), &["pkg/__init__.py"]);
    assert_eq!(out.status.code(), Some(0), "{}", String::from_utf8_lossy(&out.stderr));
    let all: Value = serde_json::from_slice(&out.stdout).unwrap();
    let module = &all["modules"]["pkg.a"];
    assert_eq!(keys(&module["functions"]), vec!["g"], "{module}");
    assert!(module["classes"].as_object().unwrap().is_empty(), "{module}");
    // 標準ライブラリのモジュールも、挙げた名前だけになる
    assert_eq!(keys(&all["modules"]["datetime"]["classes"]), vec!["date"], "{all}");
    assert!(all["modules"]["datetime"]["functions"].as_object().unwrap().is_empty(), "{all}");
}

/// `--names` で `names` を聞いて回す。JSON は cwd の `names.json` に書く。
fn run_names(cwd: &Path, names: Value, args: &[&str]) -> Output {
    std::fs::write(cwd.join("names.json"), names.to_string()).unwrap();
    let mut all = vec!["--names", "names.json"];
    all.extend_from_slice(args);
    run(cwd, &all)
}

/// 出した JSON（終了コード 0 のとき）。
fn output_json(out: &Output) -> Value {
    assert_eq!(out.status.code(), Some(0), "{}", String::from_utf8_lossy(&out.stderr));
    serde_json::from_slice(&out.stdout).unwrap()
}

const NAMES_A: &str = "\
class C:
    x: int


def f(x: int) -> str:
    return str(x)
";

const NAMES_B: &str = "\
from a import C, f as g
";

#[test]
fn names_function_is_named_by_its_definition_and_carries_its_parameters() {
    let dir = project(&[]);
    let out = run_names(dir.path(), json!({"fractions": ["Fraction.limit_denominator", "len"]}), &[]);
    let all = output_json(&out);
    let method = &all["names"]["fractions"]["Fraction.limit_denominator"];
    assert_eq!(method["function"]["name"], "fractions.Fraction.limit_denominator", "{method}");
    assert_eq!(method["type"]["function"], "fractions.Fraction.limit_denominator", "{method}");
    let parameters = method["function"]["parameters"].as_array().unwrap();
    assert!(parameters.iter().any(|p| p["name"] == "max_denominator"), "{method}");
    assert!(method.get("class").is_none(), "{method}");
}

#[test]
fn names_class_and_function_imported_under_another_module_keep_the_defining_name() {
    let dir = project(&[("a.py", NAMES_A), ("b.py", NAMES_B)]);
    let out = run_names(dir.path(), json!({"b": ["C", "g", "nope"], "a": ["C"]}), &["a.py", "b.py"]);
    let all = output_json(&out);
    let via_b = &all["names"]["b"]["C"];
    let direct = &all["names"]["a"]["C"];
    assert_eq!(via_b["class"]["name"], "a.C", "{via_b}");
    assert_eq!(via_b["class"]["name"], direct["class"]["name"], "{via_b} / {direct}");
    assert_eq!(via_b["file"], "a.py", "{via_b}");
    assert_eq!(via_b["class"]["fields"][0]["name"], "x", "{via_b}");
    let renamed = &all["names"]["b"]["g"];
    assert_eq!(renamed["function"]["name"], "a.f", "{renamed}");
    assert_eq!(renamed["file"], "a.py", "{renamed}");
    assert!(all["names"]["b"]["nope"].is_null(), "{all}");
}

#[test]
fn names_value_is_traced_through_imports_to_the_statement_that_defines_it() {
    let dir = project(&[
        ("v.py", "LIMIT: int = 3\nRATE = 0.1\n"),
        ("w.py", "from v import LIMIT as CAP\nfrom v import *\nOWN = CAP\n"),
    ]);
    let out = run_names(dir.path(), json!({"w": ["CAP", "RATE", "OWN"], "decimal": ["ROUND_DOWN"]}), &["v.py", "w.py"]);
    let all = output_json(&out);
    let w = &all["names"]["w"];
    assert_eq!(w["CAP"]["definitions"], json!([{"module": "v", "name": "LIMIT"}]), "{w}");
    assert_eq!(w["RATE"]["definitions"], json!([{"module": "v", "name": "RATE"}]), "{w}");
    assert_eq!(w["OWN"]["definitions"], json!([{"module": "w", "name": "OWN"}]), "{w}");
    let typeshed = &all["names"]["decimal"]["ROUND_DOWN"];
    assert_eq!(typeshed["definitions"], json!([{"module": "_decimal", "name": "ROUND_DOWN"}]), "{typeshed}");
}

#[test]
fn names_function_class_and_module_have_no_definitions_key() {
    let dir = project(&[]);
    let out = run_names(dir.path(), json!({"os": ["path", "getcwd"], "decimal": ["Decimal"]}), &[]);
    let all = output_json(&out);
    for answer in [&all["names"]["os"]["path"], &all["names"]["os"]["getcwd"], &all["names"]["decimal"]["Decimal"]] {
        assert!(answer.get("definitions").is_none(), "{answer}");
    }
}

#[test]
fn names_of_an_unresolved_module_are_all_null() {
    let dir = project(&[]);
    let out = run_names(dir.path(), json!({"no.such.module": ["a", "b.c"]}), &[]);
    let all = output_json(&out);
    assert_eq!(all["names"]["no.such.module"], json!({"a": null, "b.c": null}), "{all}");
}

#[test]
fn name_that_is_a_module_is_the_module_answer() {
    let dir = project(&[]);
    let out = run_names(dir.path(), json!({"os": ["path"]}), &[]);
    let all = output_json(&out);
    let answer = &all["names"]["os"]["path"];
    assert_eq!(answer["type"], json!({"module": "os.path"}), "{answer}");
    assert_eq!(answer["module"], "os.path", "{answer}");
}

#[test]
fn names_key_is_left_out_without_the_option() {
    let dir = project(&[("pkg/__init__.py", ""), ("pkg/a.py", NAMES_A)]);
    let out = run(dir.path(), &["pkg/a.py"]);
    let all = output_json(&out);
    assert!(all.get("names").is_none(), "{all}");
}

const CALL_CLASS: &str = "\
class C:
    def __call__(self, x: int) -> str:
        return str(x)


class D(C):
    pass


class G:
    def __getattr__(self, name: str) -> int:
        return 1


class P:
    @property
    def ro(self) -> int:
        return 1

    @property
    def rw(self) -> int:
        return 1

    @rw.setter
    def rw(self, value: int) -> None:
        pass


class A:
    class B:
        def c(self) -> int:
            return 1
";

#[test]
fn names_class_own_dunder_is_not_the_metaclass_one() {
    // `Thread.__init__` は Thread の本体の定義。メタクラス `type` の `__init__` に落ちない
    let dir = project(&[]);
    let out = run_names(dir.path(), json!({"threading": ["Thread.__init__"]}), &[]);
    let all = output_json(&out);
    let answer = &all["names"]["threading"]["Thread.__init__"];
    assert_eq!(answer["function"]["name"], "threading.Thread.__init__", "{answer}");
}

#[test]
fn names_class_call_is_the_class_own_method() {
    let dir = project(&[("m.py", CALL_CLASS)]);
    let out = run_names(dir.path(), json!({"m": ["C.__call__", "D.__call__"]}), &["m.py"]);
    let all = output_json(&out);
    let own = &all["names"]["m"]["C.__call__"];
    assert_eq!(own["function"]["name"], "m.C.__call__", "{own}");
    assert_eq!(own["type"]["function"], "m.C.__call__", "{own}");
}

#[test]
fn names_inherited_method_is_the_base_class_definition() {
    let dir = project(&[("m.py", CALL_CLASS)]);
    let out = run_names(dir.path(), json!({"m": ["D.__call__"]}), &["m.py"]);
    let all = output_json(&out);
    let inherited = &all["names"]["m"]["D.__call__"];
    assert_eq!(inherited["function"]["name"], "m.C.__call__", "{inherited}");
}

#[test]
fn names_missing_attribute_of_a_class_with_getattr_is_null() {
    let dir = project(&[("m.py", CALL_CLASS)]);
    let out = run_names(dir.path(), json!({"m": ["G.nope", "G.__getattr__"]}), &["m.py"]);
    let all = output_json(&out);
    assert!(all["names"]["m"]["G.nope"].is_null(), "{all}");
    assert_eq!(all["names"]["m"]["G.__getattr__"]["function"]["name"], "m.G.__getattr__", "{all}");
}

#[test]
fn names_property_has_a_setter_only_when_it_has_one() {
    let dir = project(&[("m.py", CALL_CLASS)]);
    let out = run_names(dir.path(), json!({"m": ["P.ro", "P.rw"]}), &["m.py"]);
    let all = output_json(&out);
    let read_only = &all["names"]["m"]["P.ro"]["type"]["property"];
    assert!(read_only.get("getter").is_some(), "{read_only}");
    assert!(read_only.get("setter").is_none(), "{read_only}");
    let writable = &all["names"]["m"]["P.rw"]["type"]["property"];
    assert_eq!(writable["setter"]["function"], "m.P.rw", "{writable}");
}

#[test]
fn names_nested_class_member_is_found_through_each_class() {
    let dir = project(&[("m.py", CALL_CLASS)]);
    let out = run_names(dir.path(), json!({"m": ["A.B.c", "A.B.nope"]}), &["m.py"]);
    let all = output_json(&out);
    assert_eq!(all["names"]["m"]["A.B.c"]["function"]["name"], "m.A.B.c", "{all}");
    assert!(all["names"]["m"]["A.B.nope"].is_null(), "{all}");
}

/// 常駐の ty-types。問いを 1 行ずつ送り、答えを 1 行ずつ読む（次の問いは前の答えを見て決められる）。
struct Server {
    child: std::process::Child,
    stdin: Option<std::process::ChildStdin>,
    stdout: std::io::BufReader<std::process::ChildStdout>,
}

impl Server {
    fn start(cwd: &Path) -> Self {
        use std::process::Stdio;
        let mut child = Command::new(env!("CARGO_BIN_EXE_ty-types"))
            .current_dir(cwd)
            .arg("--serve")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let stdin = child.stdin.take();
        let stdout = std::io::BufReader::new(child.stdout.take().unwrap());
        Self { child, stdin, stdout }
    }

    /// 問いを 1 行で送り、答えの 1 行を JSON で読む（問いの文字列をそのまま送る）。
    fn ask_line(&mut self, line: &str) -> Value {
        use std::io::{BufRead, Write};
        let stdin = self.stdin.as_mut().unwrap();
        writeln!(stdin, "{line}").unwrap();
        stdin.flush().unwrap();
        let mut reply = String::new();
        self.stdout.read_line(&mut reply).unwrap();
        serde_json::from_str(&reply).unwrap_or_else(|e| panic!("答えが 1 行の JSON でない: {reply} ({e})"))
    }

    fn ask(&mut self, question: &Value) -> Value {
        self.ask_line(&question.to_string())
    }

    /// 入力を閉じて、終わるのを待つ。
    fn finish(mut self) -> std::process::ExitStatus {
        drop(self.stdin.take());
        self.child.wait().unwrap()
    }
}

#[test]
fn serve_answers_each_question_like_one_run_and_can_use_the_last_answer() {
    let dir = project(&[]);
    let mut server = Server::start(dir.path());
    let first = server.ask(&json!({"names": {"fractions": ["Fraction"]}}));
    assert_eq!(first, output_json(&run_names(dir.path(), json!({"fractions": ["Fraction"]}), &[])));
    // 2 行目の問いは 1 行目の答え（クラスの完全な名前）から作る
    let class = first["names"]["fractions"]["Fraction"]["class"]["name"].as_str().unwrap();
    assert_eq!(class, "fractions.Fraction", "{first}");
    let short = class.rsplit('.').next().unwrap();
    let second = server.ask(&json!({"names": {"fractions": [format!("{short}.limit_denominator")]}}));
    assert_eq!(
        second["names"]["fractions"]["Fraction.limit_denominator"]["function"]["name"],
        "fractions.Fraction.limit_denominator",
        "{second}"
    );
    assert_eq!(second, output_json(&run_names(dir.path(), json!({"fractions": ["Fraction.limit_denominator"]}), &[])));
    assert_eq!(server.finish().code(), Some(0));
}

#[test]
fn serve_reports_a_broken_line_as_error_and_goes_on() {
    let dir = project(&[]);
    let mut server = Server::start(dir.path());
    let broken = server.ask_line("not json");
    assert!(broken["error"].is_string(), "{broken}");
    let unknown = server.ask_line(r#"{"names": {}, "nope": 1}"#);
    assert!(unknown["error"].as_str().unwrap().contains("nope"), "{unknown}");
    let answer = server.ask(&json!({"names": {"fractions": ["Fraction"]}}));
    assert_eq!(answer["names"]["fractions"]["Fraction"]["class"]["name"], "fractions.Fraction", "{answer}");
    assert_eq!(server.finish().code(), Some(0));
}

#[test]
fn serve_exits_with_zero_when_input_closes() {
    let dir = project(&[]);
    let server = Server::start(dir.path());
    assert_eq!(server.finish().code(), Some(0));
}

#[test]
fn stub_definition_names_the_real_source_line_in_a_py_file() {
    let dir = project(&[
        ("m.pyi", "def f(x: int) -> str: ...\n"),
        ("m.py", "\n\ndef f(x):\n    return str(x)\n"),
        ("k.pyi", "class K: ...\n"),
        ("k.py", "\n\nclass K:\n    pass\n"),
    ]);
    let out = run_names(dir.path(), json!({"m": ["f"], "k": ["K"]}), &[]);
    let all = output_json(&out);
    let f = &all["names"]["m"]["f"];
    assert!(f["file"].as_str().unwrap().ends_with("m.pyi"), "{f}");
    assert_eq!(f["source"], json!({"file": "m.py", "line": 3}), "{f}");
    let k = &all["names"]["k"]["K"];
    assert_eq!(k["source"], json!({"file": "k.py", "line": 3}), "{k}");
    // 定義のある `--module` の答えも同じ source を持つ
    let out = run(dir.path(), &["--module", "m"]);
    let module = output_json(&out);
    assert_eq!(module["modules"]["m"]["functions"]["f"]["source"], json!({"file": "m.py", "line": 3}), "{module}");
}

#[test]
fn a_definition_already_in_a_py_file_has_no_source_key() {
    let dir = project(&[("n.py", "def g():\n    pass\n")]);
    let out = run_names(dir.path(), json!({"n": ["g"]}), &[]);
    let g = &output_json(&out)["names"]["n"]["g"];
    assert_eq!(g["file"], "n.py", "{g}");
    assert!(g.get("source").is_none(), "{g}");
}

/// 注釈として読む名前の答え（`annotation`）の材料。値としての型（`type`）からは分からない意味を、ty の型の式の読みで出すことを固める。
const ALIASES: &str = "\
from typing import Annotated, NewType, Union
import datetime
A = Annotated[datetime.datetime, \"x\"]
B = Union[int, str]
type C = list[int]
D = NewType(\"D\", int)
class K: ...
def f() -> None: ...
v = 3
";

/// 名前を型の注釈として使ったときの型（`annotation`）。`Annotated` は中の型、`Union` は共用型、`type` の別名は別名の節、`NewType` は newtype の節、クラスはそのインスタンス。
/// 型として使えない関数・普通の値は鍵が無い。
#[test]
fn annotation_is_the_type_the_name_means_as_an_annotation() {
    let dir = project(&[("ann.py", ALIASES)]);
    let out = run_names(dir.path(), json!({"ann": ["A", "B", "C", "D", "K", "f", "v"]}), &["ann.py"]);
    let all = output_json(&out);
    let names = &all["names"]["ann"];

    assert_eq!(names["A"]["annotation"]["class"], "datetime.datetime", "{names}");
    assert_eq!(names["A"]["annotation"]["args"], json!([]), "{names}");

    let union = names["B"]["annotation"]["union"].as_array().unwrap();
    let classes: Vec<&Value> = union.iter().map(|t| &t["class"]).collect();
    assert_eq!(union.len(), 2, "{names}");
    assert!(classes.contains(&&json!("builtins.int")) && classes.contains(&&json!("builtins.str")), "{names}");

    assert_eq!(names["C"]["annotation"]["alias"], "ann.C", "{names}");
    assert_eq!(names["C"]["annotation"]["value"]["class"], "builtins.list", "{names}");

    assert_eq!(names["D"]["annotation"]["newtype"], "ann.D", "{names}");
    assert_eq!(names["D"]["annotation"]["base"]["class"], "builtins.int", "{names}");

    assert_eq!(names["K"]["annotation"]["class"], "ann.K", "{names}");
    assert_eq!(names["K"]["annotation"]["args"], json!([]), "{names}");

    assert!(names["f"].get("annotation").is_none(), "{names}");
    assert!(names["v"].get("annotation").is_none(), "{names}");
}

const SHAPES: &str = "\
from typing import Protocol


class HasArea(Protocol):
    def area(self) -> int: ...


class Sized(HasArea, Protocol):
    def size(self) -> int: ...


class Square:
    def area(self) -> int:
        return 4


class Text:
    def area(self) -> str:
        return ''


def outer() -> None:
    class Local:
        def area(self) -> int:
            return 1


class Explicit(HasArea):
    pass


def plain() -> None:
    pass
";

/// `--implementers` で `implementers` を聞いて回す。JSON は cwd の `implementers.json` に書く。
fn run_implementers(cwd: &Path, question: Value) -> Output {
    std::fs::write(cwd.join("implementers.json"), question.to_string()).unwrap();
    run(cwd, &["--implementers", "implementers.json"])
}

/// Protocol のクラスごとに、ファイルのクラスのうちインスタンスを代入できる物を、定義の順に並べる。メソッドの型が合わない物・
/// Protocol のクラス（子の Protocol も）は並べない。関数の中のクラスと、Protocol を明示して継いだクラスも並べる。並べたクラスの
/// MRO は `class_mro` に出る。Protocol でない名前・無い名前は null。
#[test]
fn implementers_are_the_classes_ty_can_assign_to_the_protocol() {
    let dir = project(&[("shapes.py", SHAPES)]);
    let out = run_implementers(
        dir.path(),
        json!({"protocols": {"shapes": ["HasArea", "Square", "plain", "nope"]}, "files": ["shapes.py"]}),
    );
    let all = output_json(&out);
    let answers = &all["implementers"]["shapes"];
    assert_eq!(
        answers["HasArea"],
        json!(["shapes.Square", "shapes.outer.<locals>.Local", "shapes.Explicit"]),
        "{answers}"
    );
    assert!(answers["Square"].is_null(), "{answers}");
    assert!(answers["plain"].is_null(), "{answers}");
    assert!(answers["nope"].is_null(), "{answers}");
    assert_eq!(all["class_mro"]["shapes.Explicit"], json!(["shapes.HasArea"]), "{all}");
}
