//! ty-mccabe と ty-types が共有する、ty のプロジェクトの作り方・ファイルの読み方・構文の検査。

use std::path::PathBuf;

use anyhow::{Result, anyhow, bail};
use rayon::prelude::*;
use ruff_db::diagnostic::DiagnosticId;
use ruff_db::files::{File, system_path_to_file};
use ruff_db::parsed::parsed_module;
use ruff_db::source::source_text;
use ruff_db::system::{OsSystem, SystemPathBuf};
use ty_project::parallel::ParallelIteratorExt as _;
use ty_project::{ProjectDatabase, ProjectMetadata, SemanticDb as _};
use ty_python_semantic::types::check_types;

/// `root`（今のディレクトリからのパス）を根とする ty のプロジェクトを、設定と仮想環境を読んで作る。
pub fn open(root: &str) -> Result<ProjectDatabase> {
    let project = utf8(std::path::absolute(root)?)?;
    let system = OsSystem::new(&project);
    let mut metadata = ProjectMetadata::discover(&project, &system)?;
    metadata.apply_configuration_files(&system)?;
    ProjectDatabase::fallible(metadata, system)
}

pub fn utf8(p: PathBuf) -> Result<SystemPathBuf> {
    SystemPathBuf::from_path_buf(p).map_err(|p| anyhow!("UTF-8 でないパス: {}", p.display()))
}

/// 同じファイルを 2 度数えないよう、絶対パスにして並べ、重ねを外す（同じディレクトリを重ねて渡した・入れ子のディレクトリを
/// 渡した場合）。
pub fn canonical(paths: Vec<PathBuf>) -> Result<Vec<PathBuf>> {
    let mut paths = paths.into_iter().map(std::fs::canonicalize).collect::<Result<Vec<_>, _>>()?;
    paths.sort();
    paths.dedup();
    Ok(paths)
}

pub fn files(db: &ProjectDatabase, paths: &[PathBuf]) -> Result<Vec<File>> {
    paths
        .iter()
        .map(|p| system_path_to_file(db, &utf8(p.clone())?).map_err(|e| anyhow!("{}: {e:?}", p.display())))
        .collect()
}

/// 数えるまえに、読めないファイル・構文の誤りのあるファイルで止める。ty は読めなければ空の文として扱い、構文の誤りは
/// 構文解析の後で見つかるもの（同じ名前の引数など）もあるので、型推論を先に済ませて確かめる（ty check と同じく、
/// ファイルを rayon で並べ、ジョブごとに ty のデータベースを複製する）。
pub fn check_syntax(db: &ProjectDatabase, files: &[File], shown: &[String]) -> Result<()> {
    for (file, name) in files.iter().zip(shown) {
        if let Some(e) = source_text(db, *file).read_error() {
            bail!("{name}: 読めない: {e}");
        }
        let module = parsed_module(db, db.program_file(*file).python_file(db)).load(db);
        if let Some(e) = module.errors().first() {
            bail!("{name}: 構文の誤り: {}", e.error);
        }
    }
    let syntax_errors: Vec<Option<String>> = files
        .par_iter()
        .map_with_db(db, |db, file| {
            let diagnostics = check_types(db, db.program_file(*file));
            let error = diagnostics.iter().find(|d| d.id() == DiagnosticId::InvalidSyntax);
            error.map(|d| d.concise_message().to_string())
        })
        .collect();
    for (name, error) in shown.iter().zip(&syntax_errors) {
        if let Some(message) = error {
            bail!("{name}: 構文の誤り: {message}");
        }
    }
    Ok(())
}
