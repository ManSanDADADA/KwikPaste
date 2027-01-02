//! 用户主动选择时从小米下载 MiSans VF，校验后仅存入本机的快贴字体目录。

use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result, ensure};
use flate2::read::DeflateDecoder;
use kwikpaste_core::{Core, CorePaths, runtime::hop};
use reqwest::{StatusCode, header};
use sha2::{Digest, Sha256};

use crate::{DownloadProgress, download, http};

pub const FAMILY: &str = "MiSans VF";
const FILE: &str = "MiSansVF-4.009.ttf";
const FONT_SIZE: u64 = 20_093_424;
const SHA256: &str = "0ddef90648998900175cfdca9a6f087a2544c182f130b0ad4f7e94a03a115e79";
const URL: &str = "https://hyperos.mi.com/font-download/MiSans.zip";
pub const LICENSE_URL: &str = "https://hyperos.mi.com/font-download/MiSans%E5%AD%97%E4%BD%93%E7%9F%A5%E8%AF%86%E4%BA%A7%E6%9D%83%E8%AE%B8%E5%8F%AF%E5%8D%8F%E8%AE%AE.pdf";
const LICENSE: &str = "MiSans-License.pdf";
const LICENSE_SHA256: &str = "4a93a27cd2bd81b3b5ecfd0a853144a876fa26938a93a68443c67d74172fcb86";
const LICENSE_SIZE: usize = 79_535;
// 官方 4.009 归档中 MiSansVF.ttf 的 Deflate 数据段，不含 ZIP 文件头与数据描述符。
const ETAG: &str = "\"-2542460243451786518-0\"";
const START: u64 = 213_458_546;
const COMPRESSED_SIZE: u64 = 14_410_630;
const END: u64 = START + COMPRESSED_SIZE - 1;
const ARCHIVE_SIZE: u64 = 227_880_072;
const MAX_ARCHIVE_SIZE: u64 = 256 * 1024 * 1024;

/// 字体列表只做轻量检查，实际加载前再核对完整摘要。
pub fn is_installed(paths: &CorePaths) -> bool {
    fs::metadata(paths.fonts_dir().join(FILE))
        .is_ok_and(|meta| meta.is_file() && meta.len() == FONT_SIZE)
}

/// 仅从本地读取。启动时恢复用户的选择不会触发下载。
pub fn load(paths: &CorePaths) -> Result<Vec<u8>> {
    verified(File::open(paths.fonts_dir().join(FILE))?)
}

/// 只删除应用目录内本版安装的两个已校验文件。目录中其他字体、系统字体都不受影响。
pub fn remove(paths: &CorePaths) -> Result<()> {
    let dir = paths.fonts_dir();
    let path = dir.join(FILE);
    if path.try_exists()? {
        let _font = load(paths)?;
        fs::remove_file(path)?;
    }
    if let Some(path) = license_path(paths)
        && let Err(error) = fs::remove_file(path)
    {
        log::warn!("could not remove the cached font license: {error}");
    }
    Ok(())
}

/// 仅将核对过的官方协议交给系统查看器。
pub fn license_path(paths: &CorePaths) -> Option<PathBuf> {
    let path = paths.fonts_dir().join(LICENSE);
    let mut bytes = Vec::new();
    File::open(&path)
        .ok()?
        .take(LICENSE_SIZE as u64 + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    valid_license(&bytes).then_some(path)
}

fn valid_license(bytes: &[u8]) -> bool {
    bytes.len() == LICENSE_SIZE && format!("{:x}", Sha256::digest(bytes)) == LICENSE_SHA256
}

/// 字体连同许可原件一起保存，两者都不进安装包。
async fn download_license(client: &reqwest::Client) -> Result<Vec<u8>> {
    let response = client.get(LICENSE_URL).send().await?.error_for_status()?;
    let license = http::read_limited(response, LICENSE_SIZE).await?;
    ensure!(valid_license(&license), "invalid MiSans license");
    Ok(license)
}

/// 有效缓存直接复用，缺失或损坏才联网。下载、校验和落盘都在 core 后台执行。
pub async fn install(
    core: &Core,
    on_progress: impl Fn(DownloadProgress) + Send + Sync + 'static,
) -> kwikpaste_core::Result<Vec<u8>> {
    let runtime = core.runtime();
    let core = core.clone();
    hop(runtime, async move {
        let paths = core.paths().clone();
        if is_installed(&paths)
            && let Ok(bytes) = tokio::task::spawn_blocking(move || load(&paths))
                .await
                .context("MiSans cache task did not finish")?
        {
            return Ok(bytes);
        }
        core.ensure_online()?;
        let client = http::updater_client(&core.info().version)?;
        let license = download_license(&client).await?;
        core.ensure_online()?;
        let temp = tempfile::NamedTempFile::new()
            .context("could not create MiSans download file")?
            .into_temp_path();
        let partial = fetch(&client, URL, &temp, &on_progress).await?;
        let dir = core.paths().fonts_dir();
        tokio::task::spawn_blocking(move || cache(&temp, partial, &dir, &license))
            .await
            .context("MiSans installation task did not finish")?
            .map_err(Into::into)
    })
    .await
}

/// 校验成功后在目标目录原子替换，安装中断时不会留下半截字体。
fn cache(source: &Path, partial: bool, dir: &Path, license: &[u8]) -> Result<Vec<u8>> {
    let bytes = extract(File::open(source)?, partial)?;
    fs::create_dir_all(dir)?;
    for (name, data) in [(LICENSE, license), (FILE, bytes.as_slice())] {
        let mut staged = tempfile::NamedTempFile::new_in(dir)?;
        staged.write_all(data)?;
        staged.as_file().sync_all()?;
        staged.persist(dir.join(name))?;
    }
    Ok(bytes)
}

/// 只取可变字体。代理忽略 Range 或上游重打包时，按 200 响应读完整归档，仍限制实际写入量。
async fn fetch(
    client: &reqwest::Client,
    url: &str,
    dest: &Path,
    on_progress: &(dyn Fn(DownloadProgress) + Send + Sync),
) -> Result<bool> {
    let response = client
        .get(url)
        .header(header::RANGE, format!("bytes={START}-{END}"))
        .header(header::IF_RANGE, ETAG)
        .send()
        .await?
        .error_for_status()?;
    let partial = response.status() == StatusCode::PARTIAL_CONTENT;
    let limit = if partial {
        let expected = format!("bytes {START}-{END}/{ARCHIVE_SIZE}");
        ensure!(
            response
                .headers()
                .get(header::CONTENT_RANGE)
                .is_some_and(|value| value == expected.as_str()),
            "unexpected MiSans content range"
        );
        COMPRESSED_SIZE
    } else {
        ensure!(
            response.status() == StatusCode::OK,
            "unexpected MiSans response status"
        );
        MAX_ARCHIVE_SIZE
    };
    let count = download::save_response(response, dest, limit, on_progress).await?;
    ensure!(
        !partial || count == COMPRESSED_SIZE,
        "incomplete MiSans range"
    );
    Ok(partial)
}

/// 全包只按文件名定位目标项，不按归档路径解压到磁盘。
fn extract(file: File, partial: bool) -> Result<Vec<u8>> {
    if partial {
        return verified(DeflateDecoder::new(file));
    }
    let mut archive = zip::ZipArchive::new(file)?;
    let name = archive
        .file_names()
        .find(|name| name.rsplit('/').next() == Some("MiSansVF.ttf"))
        .context("MiSansVF.ttf missing from MiSans.zip")?
        .to_owned();
    verified(archive.by_name(&name)?)
}

/// 解压及本地回读都以实际字节数为限，只有固定版本的原版字体才交给系统渲染。
fn verified(reader: impl Read) -> Result<Vec<u8>> {
    let mut bytes = Vec::with_capacity(FONT_SIZE as usize + 1);
    reader.take(FONT_SIZE + 1).read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() as u64 == FONT_SIZE && format!("{:x}", Sha256::digest(&bytes)) == SHA256,
        "invalid MiSans VF 4.009"
    );
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http::testing::{Reply, Server};
    use crate::testing::TestCore;
    use std::io::Cursor;
    use std::sync::Mutex;

    #[tokio::test]
    async fn invalid_or_short_range_is_rejected() {
        for range in [
            String::from("bytes 0-2/100"),
            format!("bytes {START}-{END}/{ARCHIVE_SIZE}"),
        ] {
            let reply = Reply {
                status: "206 Partial Content",
                ..Reply::ok(b"abc".to_vec())
            };
            let server = Server::start(vec![reply.header("Content-Range", &range)]);
            let out = tempfile::NamedTempFile::new().unwrap();
            let result = fetch(&reqwest::Client::new(), &server.base, out.path(), &|_| {}).await;
            assert!(result.is_err());
        }
    }

    #[tokio::test]
    async fn ignored_range_reads_full_zip_but_rejects_an_unverified_font() {
        let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
        writer
            .start_file(
                "MiSans/可变字体/MiSansVF.ttf",
                zip::write::SimpleFileOptions::default(),
            )
            .unwrap();
        writer.write_all(b"invalid").unwrap();
        let archive = writer.finish().unwrap().into_inner();
        let server = Server::start(vec![Reply::ok(archive)]);
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("archive");
        let progress = Mutex::new(None);
        let partial = fetch(&reqwest::Client::new(), &server.base, &out, &|step| {
            *progress.lock().unwrap() = step.progress;
        })
        .await
        .unwrap();
        assert!(!partial);
        assert_eq!(progress.into_inner().unwrap(), Some(1.0));
        let headers = server.requests()[0].headers.to_lowercase();
        assert!(headers.contains(&format!("range: bytes={START}-{END}")));
        assert!(headers.contains(&format!("if-range: {ETAG}")));
        let prior = dir.path().join(FILE);
        fs::write(&prior, b"prior").unwrap();
        assert!(
            cache(&out, partial, dir.path(), b"license")
                .unwrap_err()
                .to_string()
                .contains("invalid MiSans")
        );
        assert_eq!(fs::read(prior).unwrap(), b"prior");
    }

    #[test]
    fn same_length_corruption_cannot_bypass_verification_or_offline_mode() {
        let fixture = TestCore::start("2.2.0");
        let core = &fixture.core;
        fixture
            .block_on(core.update_settings(serde_json::json!({"general": {"offlineMode": true}})))
            .unwrap();
        let dir = core.paths().fonts_dir();
        fs::create_dir_all(&dir).unwrap();
        File::create(dir.join(FILE))
            .unwrap()
            .set_len(FONT_SIZE)
            .unwrap();
        assert!(is_installed(core.paths()));
        assert!(load(core.paths()).is_err());
        let error = fixture
            .block_on(install(core, |_| panic!("unexpected download")))
            .unwrap_err();
        assert_eq!(
            error.to_string(),
            core.ensure_online().unwrap_err().to_string()
        );
    }
}
