//! 安装包和卸载程序的文件格式：
//!
//! ```text
//! 安装包       [外壳 exe][xz 流                ]["KPSETUP1"][xz 流长度 u64 LE]
//! uninstall.exe [外壳 exe][清单 JSON（files 为空）]["KPUNINS1"][JSON 长度 u64 LE]
//! ```
//!
//! xz 流解开是 `u32 LE 清单长度` + 清单 JSON + 按清单顺序拼接的文件内容；xz 自带 CRC64，
//! 截断或改坏的安装包解压时报 [`Corrupt`]。

use std::fs::{self, File};
use std::io::{self, BufReader, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use anyhow::{Context as _, bail};
use lzma_rust2::{FilterType, XzOptions, XzReader, XzWriter};

use crate::manifest::{MANIFEST_FILE, Manifest, STUB_FILE, relative_path};

const SETUP_MAGIC: &[u8; 8] = b"KPSETUP1";
const UNINSTALL_MAGIC: &[u8; 8] = b"KPUNINS1";
const TRAILER_LEN: u64 = 16;
const MAX_MANIFEST_LEN: u64 = 1 << 20;

/// 安装包坏了（截断、改动、校验不过）。外壳据此提示重新下载。
#[derive(Debug)]
pub struct Corrupt;

impl std::fmt::Display for Corrupt {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the installer is damaged")
    }
}

impl std::error::Error for Corrupt {}

/// exe 尾部带了什么。
#[derive(Debug)]
pub enum Embedded {
    /// 安装包。
    Setup { stub_len: u64, data_len: u64 },
    /// 卸载程序。
    Uninstall { manifest: Box<Manifest> },
    /// 光外壳（解压目录里的 `kwikpaste-setup.exe`）。
    Bare,
}

/// 读 exe 尾部。
pub fn inspect(exe: &Path) -> anyhow::Result<Embedded> {
    let mut file = File::open(exe).with_context(|| format!("failed to open {exe:?}"))?;
    let len = file.metadata()?.len();
    if len < TRAILER_LEN {
        return Ok(Embedded::Bare);
    }
    file.seek(SeekFrom::Start(len - TRAILER_LEN))?;
    let mut trailer = [0u8; TRAILER_LEN as usize];
    file.read_exact(&mut trailer)?;
    let (magic, data_len) = trailer.split_at(8);
    let data_len = u64::from_le_bytes(data_len.try_into().unwrap_or_default());
    let magic: &[u8; 8] = magic.try_into().unwrap_or(&[0; 8]);
    if magic != SETUP_MAGIC && magic != UNINSTALL_MAGIC {
        return Ok(Embedded::Bare);
    }
    let Some(stub_len) = len
        .checked_sub(TRAILER_LEN)
        .and_then(|rest| rest.checked_sub(data_len))
    else {
        return Err(Corrupt.into());
    };
    if magic == SETUP_MAGIC {
        return Ok(Embedded::Setup { stub_len, data_len });
    }

    if data_len > MAX_MANIFEST_LEN {
        return Err(Corrupt.into());
    }
    file.seek(SeekFrom::Start(stub_len))?;
    let mut json = vec![0u8; data_len as usize];
    file.read_exact(&mut json)?;
    let manifest = Manifest::parse(&json).map_err(|_| Corrupt)?;
    Ok(Embedded::Uninstall {
        manifest: Box::new(manifest),
    })
}

fn xz_reader(exe: &Path, stub_len: u64, data_len: u64) -> anyhow::Result<XzReader<impl Read>> {
    let mut file = File::open(exe).with_context(|| format!("failed to open {exe:?}"))?;
    file.seek(SeekFrom::Start(stub_len))?;
    Ok(XzReader::new(
        BufReader::with_capacity(1 << 16, file.take(data_len)),
        false,
    ))
}

fn read_header(reader: &mut impl Read) -> anyhow::Result<Manifest> {
    let mut len = [0u8; 4];
    reader.read_exact(&mut len).map_err(|_| Corrupt)?;
    let len = u64::from(u32::from_le_bytes(len));
    if len > MAX_MANIFEST_LEN {
        return Err(Corrupt.into());
    }
    let mut json = vec![0u8; len as usize];
    reader.read_exact(&mut json).map_err(|_| Corrupt)?;
    Manifest::parse(&json).map_err(|_| Corrupt.into())
}

/// 只解开清单（系统版本检查在解压文件之前做）。
pub fn read_manifest(exe: &Path, stub_len: u64, data_len: u64) -> anyhow::Result<Manifest> {
    read_header(&mut xz_reader(exe, stub_len, data_len)?)
}

/// 把安装包解压进 `dest`：清单里的文件、`setup.json` 和外壳本体 `kwikpaste-setup.exe`。
pub fn extract(exe: &Path, stub_len: u64, data_len: u64, dest: &Path) -> anyhow::Result<Manifest> {
    fs::create_dir_all(dest).with_context(|| format!("failed to create {dest:?}"))?;
    let mut reader = xz_reader(exe, stub_len, data_len)?;
    let manifest = read_header(&mut reader)?;
    let mut buffer = vec![0u8; 1 << 16];
    for entry in &manifest.files {
        let Some(relative) = relative_path(&entry.path) else {
            return Err(Corrupt.into());
        };
        let path = dest.join(relative);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).with_context(|| format!("failed to create {parent:?}"))?;
        }
        let mut out = BufWriter::new(
            File::create(&path).with_context(|| format!("failed to create {path:?}"))?,
        );
        let mut left = entry.size;
        while left > 0 {
            let want = buffer
                .len()
                .min(usize::try_from(left).unwrap_or(usize::MAX));
            let read = reader.read(&mut buffer[..want]).map_err(|_| Corrupt)?;
            if read == 0 {
                return Err(Corrupt.into());
            }
            out.write_all(&buffer[..read])
                .with_context(|| format!("failed to write {path:?}"))?;
            left -= read as u64;
        }
        out.flush()
            .with_context(|| format!("failed to write {path:?}"))?;
    }
    // 读到流尾才会校验最后一块的 CRC；多出来的数据同样算坏包。
    if reader.read(&mut buffer).map_err(|_| Corrupt)? != 0 {
        return Err(Corrupt.into());
    }

    copy_prefix(exe, stub_len, &dest.join(STUB_FILE))?;
    fs::write(
        dest.join(MANIFEST_FILE),
        serde_json::to_vec_pretty(&manifest)?,
    )
    .context("failed to write the setup manifest")?;
    Ok(manifest)
}

fn copy_prefix(exe: &Path, len: u64, to: &Path) -> anyhow::Result<()> {
    let mut from = File::open(exe)?.take(len);
    let mut out = File::create(to).with_context(|| format!("failed to create {to:?}"))?;
    let copied = io::copy(&mut from, &mut out)?;
    if copied != len {
        bail!("short copy of the setup stub");
    }
    Ok(())
}

/// 外壳本体 + 只有清单的数据 → uninstall.exe。
pub fn write_uninstaller(stub: &Path, manifest: &Manifest, dest: &Path) -> anyhow::Result<()> {
    let mut bytes = fs::read(stub).with_context(|| format!("failed to read {stub:?}"))?;
    let identity_only = Manifest {
        files: Vec::new(),
        ..manifest.clone()
    };
    let json = serde_json::to_vec(&identity_only)?;
    bytes.extend_from_slice(&json);
    bytes.extend_from_slice(UNINSTALL_MAGIC);
    bytes.extend_from_slice(&(json.len() as u64).to_le_bytes());
    fs::write(dest, bytes).with_context(|| format!("failed to write {dest:?}"))
}

/// 主程序架构对应的 BCJ 过滤器。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Bcj {
    X86,
    Arm64,
}

/// 外壳 + 清单 + 文件 → 安装包。`sources` 与 `manifest.files` 一一对应。
pub fn pack(
    stub: &[u8],
    manifest: &Manifest,
    sources: &[PathBuf],
    bcj: Bcj,
    out: &Path,
) -> anyhow::Result<()> {
    manifest.validate()?;
    if sources.len() != manifest.files.len() {
        bail!(
            "{} sources for {} manifest files",
            sources.len(),
            manifest.files.len()
        );
    }

    let mut file =
        BufWriter::new(File::create(out).with_context(|| format!("failed to create {out:?}"))?);
    file.write_all(stub)?;

    let mut json = serde_json::to_vec(manifest)?;
    let mut options = XzOptions::with_preset(9);
    let lzma = &mut options.lzma_options;
    lzma.nice_len = 273;
    lzma.depth_limit = 512;
    let filter = match bcj {
        Bcj::X86 => {
            lzma.lc = 4;
            lzma.pb = 1;
            FilterType::BcjX86
        }
        Bcj::Arm64 => {
            // BCJ 每四字节处理一条指令。长度前缀占四字节，JSON 尾部空格保证 PE 也对齐。
            json.resize(json.len().next_multiple_of(4), b' ');
            lzma.lc = 2;
            lzma.lp = 2;
            FilterType::BcjArm64
        }
    };
    if json.len() as u64 > MAX_MANIFEST_LEN {
        bail!("manifest exceeds the installer's size limit");
    }
    // 常规安装包的完整内容都能放进 24 MiB，带本地扩展的大包仍可使用 64 MiB。
    let size = manifest
        .files
        .iter()
        .fold(4 + json.len() as u64, |n, entry| {
            n.saturating_add(entry.size)
        });
    if size <= 24 << 20 {
        lzma.dict_size = 24 << 20;
    }
    options.prepend_pre_filter(filter, 0);

    let mut writer = XzWriter::new(file, options)?;
    writer.write_all(&(json.len() as u32).to_le_bytes())?;
    writer.write_all(&json)?;
    for (source, entry) in sources.iter().zip(&manifest.files) {
        let mut input = File::open(source).with_context(|| format!("failed to open {source:?}"))?;
        let copied = io::copy(&mut input, &mut writer)?;
        if copied != entry.size {
            bail!(
                "{source:?} is {copied} bytes, the manifest says {}",
                entry.size
            );
        }
    }
    let mut file = writer.finish()?;
    let data_len = file.stream_position()? - stub.len() as u64;
    file.write_all(SETUP_MAGIC)?;
    file.write_all(&data_len.to_le_bytes())?;
    file.flush()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::manifest::{FileEntry, Identity};

    fn sample(dir: &Path) -> (Manifest, Vec<PathBuf>) {
        let main = dir.join("main.bin");
        let extra = dir.join("extra.bin");
        let main_bytes: Vec<u8> = (0..200_000u32).map(|i| (i * 7 % 251) as u8).collect();
        fs::write(&main, &main_bytes).unwrap();
        fs::write(&extra, b"extension").unwrap();
        let manifest = Manifest {
            format: crate::manifest::FORMAT,
            version: "2.2.0".to_owned(),
            min_build: 17134,
            identity: Identity::test(),
            files: vec![
                FileEntry {
                    path: "KwikPasteBundleTest.exe".to_owned(),
                    size: main_bytes.len() as u64,
                },
                FileEntry {
                    path: "local-extensions/kwikpaste-ext-a.exe".to_owned(),
                    size: 9,
                },
            ],
        };
        (manifest, vec![main, extra])
    }

    #[test]
    fn pack_and_extract_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let (manifest, sources) = sample(dir.path());
        let stub = b"MZ fake stub".to_vec();
        let setup = dir.path().join("setup.exe");
        pack(&stub, &manifest, &sources, Bcj::X86, &setup).unwrap();

        let Embedded::Setup { stub_len, data_len } = inspect(&setup).unwrap() else {
            panic!("not a setup package");
        };
        assert_eq!(stub_len, stub.len() as u64);
        assert_eq!(read_manifest(&setup, stub_len, data_len).unwrap(), manifest);

        let out = dir.path().join("out");
        assert_eq!(extract(&setup, stub_len, data_len, &out).unwrap(), manifest);
        assert_eq!(
            fs::read(out.join("KwikPasteBundleTest.exe")).unwrap(),
            fs::read(&sources[0]).unwrap()
        );
        assert_eq!(
            fs::read(out.join("local-extensions").join("kwikpaste-ext-a.exe")).unwrap(),
            b"extension"
        );
        assert_eq!(fs::read(out.join(STUB_FILE)).unwrap(), stub);
        assert_eq!(Manifest::load(&out.join(MANIFEST_FILE)).unwrap(), manifest);

        let uninstaller = dir.path().join("uninstall.exe");
        write_uninstaller(&out.join(STUB_FILE), &manifest, &uninstaller).unwrap();
        let Embedded::Uninstall { manifest: embedded } = inspect(&uninstaller).unwrap() else {
            panic!("not an uninstaller");
        };
        assert_eq!(embedded.identity, manifest.identity);
        assert!(embedded.files.is_empty());
        assert!(matches!(
            inspect(&out.join(STUB_FILE)).unwrap(),
            Embedded::Bare
        ));
    }

    #[test]
    fn arm64_executable_starts_at_an_instruction_boundary() {
        let dir = tempfile::tempdir().unwrap();
        let (manifest, sources) = sample(dir.path());
        let setup = dir.path().join("arm64.exe");
        pack(b"MZ", &manifest, &sources, Bcj::Arm64, &setup).unwrap();
        let Embedded::Setup { stub_len, data_len } = inspect(&setup).unwrap() else {
            panic!("missing setup payload");
        };
        let mut reader = xz_reader(&setup, stub_len, data_len).unwrap();
        let mut size = [0; 4];
        reader.read_exact(&mut size).unwrap();
        assert_eq!(u32::from_le_bytes(size) % 4, 0);
        let dest = dir.path().join("out");
        assert_eq!(
            extract(&setup, stub_len, data_len, &dest).unwrap(),
            manifest
        );
        assert_eq!(
            fs::read(dest.join(&manifest.files[0].path)).unwrap(),
            fs::read(&sources[0]).unwrap()
        );
    }

    #[test]
    fn damaged_packages_are_reported_as_corrupt() {
        let dir = tempfile::tempdir().unwrap();
        let (manifest, sources) = sample(dir.path());
        let setup = dir.path().join("setup.exe");
        pack(b"MZ", &manifest, &sources, Bcj::Arm64, &setup).unwrap();
        let mut bytes = fs::read(&setup).unwrap();
        let Embedded::Setup { stub_len, data_len } = inspect(&setup).unwrap() else {
            panic!("not a setup package");
        };

        // 改掉压缩数据中间的一个字节。
        let middle = (stub_len + data_len / 2) as usize;
        bytes[middle] ^= 0x55;
        let damaged = dir.path().join("damaged.exe");
        fs::write(&damaged, &bytes).unwrap();
        let error = extract(&damaged, stub_len, data_len, &dir.path().join("x")).unwrap_err();
        assert!(error.is::<Corrupt>(), "{error:#}");

        // 截掉尾部长度字段之前的数据：长度对不上。
        let mut truncated = fs::read(&setup).unwrap();
        truncated.drain(2..1000);
        let short = dir.path().join("short.exe");
        fs::write(&short, &truncated).unwrap();
        let error = match inspect(&short) {
            Err(error) => error,
            Ok(Embedded::Setup { stub_len, data_len }) => {
                extract(&short, stub_len, data_len, &dir.path().join("y")).unwrap_err()
            }
            Ok(other) => panic!("unexpected {other:?}"),
        };
        assert!(error.is::<Corrupt>(), "{error:#}");
    }
}
