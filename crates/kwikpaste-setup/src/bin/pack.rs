//! 打包工具：外壳 + 清单 + 文件 → 安装包。在构建机上运行（arm64 包也在 x64 构建机上打）。
//!
//! ```text
//! pack --stub <kwikpaste-setup.exe> --exe <KwikPaste.exe> --version <版本> --arch x64|arm64
//!      --out <setup.exe> [--identity production|test] [--min-build <build>]
//!      [--local-extensions <目录>]
//! ```

use std::path::PathBuf;

use anyhow::{Context as _, bail};
use kwikpaste_setup::manifest::{FORMAT, FileEntry, Identity, Manifest};
use kwikpaste_setup::payload::{self, Bcj};

/// GPUI 的实际下限：Windows 10 1803。
const DEFAULT_MIN_BUILD: u32 = 17134;

struct Args {
    stub: PathBuf,
    exe: PathBuf,
    version: String,
    bcj: Bcj,
    out: PathBuf,
    identity: Identity,
    min_build: u32,
    local_extensions: Option<PathBuf>,
}

fn parse() -> anyhow::Result<Args> {
    let mut stub = None;
    let mut exe = None;
    let mut version = None;
    let mut bcj = None;
    let mut out = None;
    let mut identity = Identity::production();
    let mut min_build = DEFAULT_MIN_BUILD;
    let mut local_extensions = None;

    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        let mut value = || args.next().with_context(|| format!("{arg} needs a value"));
        match arg.as_str() {
            "--stub" => stub = Some(PathBuf::from(value()?)),
            "--exe" => exe = Some(PathBuf::from(value()?)),
            "--version" => version = Some(value()?),
            "--arch" => {
                bcj = Some(match value()?.as_str() {
                    "x64" => Bcj::X86,
                    "arm64" => Bcj::Arm64,
                    other => bail!("unknown arch {other}"),
                });
            }
            "--out" => out = Some(PathBuf::from(value()?)),
            "--identity" => {
                identity = match value()?.as_str() {
                    "production" => Identity::production(),
                    "test" => Identity::test(),
                    other => bail!("unknown identity {other}"),
                };
            }
            "--min-build" => min_build = value()?.parse().context("--min-build is not a number")?,
            "--local-extensions" => local_extensions = Some(PathBuf::from(value()?)),
            other => bail!("unknown argument {other}"),
        }
    }

    Ok(Args {
        stub: stub.context("--stub is required")?,
        exe: exe.context("--exe is required")?,
        version: version.context("--version is required")?,
        bcj: bcj.context("--arch is required")?,
        out: out.context("--out is required")?,
        identity,
        min_build,
        local_extensions,
    })
}

fn run() -> anyhow::Result<()> {
    let args = parse()?;
    let stub =
        std::fs::read(&args.stub).with_context(|| format!("failed to read {:?}", args.stub))?;
    if !stub.starts_with(b"MZ") {
        bail!("{:?} is not a Windows program", args.stub);
    }

    let size = |path: &PathBuf| -> anyhow::Result<u64> {
        Ok(std::fs::metadata(path)
            .with_context(|| format!("failed to read {path:?}"))?
            .len())
    };
    let mut files = vec![FileEntry {
        path: args.identity.exe_name(),
        size: size(&args.exe)?,
    }];
    let mut sources = vec![args.exe.clone()];
    if let Some(dir) = &args.local_extensions {
        let mut names: Vec<String> = std::fs::read_dir(dir)
            .with_context(|| format!("failed to read {dir:?}"))?
            .filter_map(|entry| entry.ok()?.file_name().into_string().ok())
            .collect();
        names.sort();
        for name in names {
            if !(name.starts_with("kwikpaste-ext-") && name.ends_with(".exe")) {
                bail!("unexpected local extension file: {name}");
            }
            let path = dir.join(&name);
            files.push(FileEntry {
                path: format!("local-extensions/{name}"),
                size: size(&path)?,
            });
            sources.push(path);
        }
    }

    let manifest = Manifest {
        format: FORMAT,
        version: args.version,
        min_build: args.min_build,
        identity: args.identity,
        files,
    };
    payload::pack(&stub, &manifest, &sources, args.bcj, &args.out)?;
    let packed = size(&args.out)?;
    println!(
        "packed {:?}: {} files, {:.2} MiB",
        args.out,
        manifest.files.len(),
        packed as f64 / 1024. / 1024.
    );
    Ok(())
}

fn main() {
    if let Err(error) = run() {
        eprintln!("pack: {error:#}");
        std::process::exit(1);
    }
}
