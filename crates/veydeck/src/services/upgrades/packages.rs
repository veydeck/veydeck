//! 上传和 GitHub 共用的完整包校验、暂存与提交逻辑。
use super::*;
use std::io::Read;
use tempfile::{NamedTempFile, TempDir};
use veydeck_upgrade::ReleasePackageNames;

const PACKAGE_LIMIT: u64 = 256 * 1024 * 1024;
const TEXT_LIMIT: u64 = 16 * 1024;

/// 只有三件套齐备后方可进入验签流程，临时文件随请求自动释放。
struct Package {
    file: NamedTempFile,
    names: ReleasePackageNames,
    checksum: String,
    signature: String,
    channel: String,
}

/// 将不符合制品格式的输入转换为可诊断的请求错误。
fn invalid(message: impl ToString) -> ApiError {
    ApiError::BadRequest(message.to_string())
}

/// 以实际读入的字节数为准，文件名和 HTTP 长度均不能代替资源上限。
pub(super) async fn upload(
    pool: &DbPool,
    multipart: &mut Multipart,
) -> ApiResult<UpgradeReleaseRecord> {
    let file = NamedTempFile::new().map_err(ApiError::Io)?;
    let mut fields = HashMap::new();
    let mut filename = None;
    while let Some(mut field) = multipart.next_field().await.map_err(ApiError::from)? {
        let key = field.name().unwrap_or_default().to_owned();
        if key == "file" && filename.is_none() {
            filename = Some(
                field
                    .file_name()
                    .ok_or_else(|| invalid("missing filename"))?
                    .to_owned(),
            );
            let mut out = tokio::fs::File::from_std(file.reopen().map_err(ApiError::Io)?);
            let mut size = 0;
            while let Some(chunk) = field.chunk().await.map_err(ApiError::from)? {
                size += chunk.len() as u64;
                if size > PACKAGE_LIMIT {
                    return Err(invalid("release exceeds 256 MiB"));
                }
                out.write_all(&chunk).await.map_err(ApiError::Io)?;
            }
            out.flush().await.map_err(ApiError::Io)?;
        } else {
            if !matches!(
                key.as_str(),
                "version" | "channel" | "targetTriple" | "sha256" | "signature"
            ) || fields.contains_key(&key)
            {
                return Err(invalid("unexpected or duplicate release field"));
            }
            let mut bytes = Vec::new();
            while let Some(chunk) = field.chunk().await.map_err(ApiError::from)? {
                if bytes.len() + chunk.len() > TEXT_LIMIT as usize {
                    return Err(invalid("release field too large"));
                }
                bytes.extend_from_slice(&chunk);
            }
            fields.insert(key, String::from_utf8(bytes).map_err(invalid)?);
        }
    }
    let mut take = |name: &str| {
        fields
            .remove(name)
            .ok_or_else(|| invalid(format!("missing {name}")))
    };
    let names =
        release_package_names(&take("version")?, &take("targetTriple")?).map_err(invalid)?;
    if filename.as_deref() != Some(&names.package) {
        return Err(invalid(
            "release filename does not match version and platform",
        ));
    }
    let version = Version::parse(&names.version).map_err(invalid)?;
    if version < Version::parse(env!("CARGO_PKG_VERSION")).map_err(invalid)? {
        return Err(invalid("cannot upload an older release")
            .with_message_key("api.upgrades.downgradeForbidden"));
    }
    let package = Package {
        file,
        names,
        channel: take("channel")?,
        checksum: take("sha256")?,
        signature: take("signature")?,
    };
    let _guard = RELEASE_ARTIFACT_LOCK.lock().await;
    ensure_release_not_running(pool, &package.names.version).await?;
    let existing = get_release_by_version(pool, &package.names.version).await?;
    if existing.as_ref().is_some_and(|r| r.source != "upload") {
        return Err(invalid("release belongs to GitHub"));
    }
    let record = existing.unwrap_or_else(|| new_upload(&package));
    import(pool, record, package).await
}

/// 为首次上传分配稳定标识，失败记录不提供任何可下载组件。
fn new_upload(package: &Package) -> UpgradeReleaseRecord {
    let id = new_uuid_v7();
    let now = Utc::now().to_rfc3339();
    UpgradeReleaseRecord {
        release_url: format!("upload://{id}"),
        release_id: id,
        version: package.names.version.clone(),
        tag_name: package.names.version.clone(),
        channel: package.channel.clone(),
        source: "upload".into(),
        assets: "[]".into(),
        checksum_status: "unknown".into(),
        signature_status: "unknown".into(),
        supported_suite_contract_versions: "[]".into(),
        suite_entry_https: false,
        published_at: None,
        synced_at: now.clone(),
        created_at: now.clone(),
        updated_at: now,
    }
}

/// 只访问 Release 列表中已登记的资产，限制长度与下载时间。
async fn download(url: &str, limit: u64) -> ApiResult<Vec<u8>> {
    let mut response = reqwest::Client::new()
        .get(url)
        .timeout(Duration::from_secs(300))
        .send()
        .await
        .and_then(reqwest::Response::error_for_status)
        .map_err(|e| invalid(e.without_url()))?;
    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|e| invalid(e.without_url()))?
    {
        if (bytes.len() + chunk.len()) as u64 > limit {
            return Err(invalid("release asset too large"));
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

/// 缓存缺失或损坏时只从登记的 GitHub 来源恢复同一份制品。
pub(super) async fn fetch(
    pool: &DbPool,
    record: UpgradeReleaseRecord,
    platform: &str,
) -> ApiResult<UpgradeReleaseRecord> {
    let names = release_package_names(&record.version, platform).map_err(invalid)?;
    let assets = assets(&record)?;
    let url = |name: &str| {
        assets
            .iter()
            .find(|a| a.name == name)
            .map(|a| a.download_url.as_str())
            .ok_or_else(|| invalid(format!("missing {name}")))
    };
    let checksum =
        String::from_utf8(download(url(&names.checksum)?, TEXT_LIMIT).await?).map_err(invalid)?;
    let signature =
        String::from_utf8(download(url(&names.signature)?, TEXT_LIMIT).await?).map_err(invalid)?;
    let file = NamedTempFile::new().map_err(ApiError::Io)?;
    tokio::fs::write(
        file.path(),
        download(url(&names.package)?, PACKAGE_LIMIT).await?,
    )
    .await
    .map_err(ApiError::Io)?;
    let channel = record.channel.clone();
    import(
        pool,
        record,
        Package {
            file,
            names,
            checksum,
            signature,
            channel,
        },
    )
    .await
}

/// 解析持久化摘要，损坏的记录不得视为空版本。
pub(super) fn assets(record: &UpgradeReleaseRecord) -> ApiResult<Vec<UpgradeAsset>> {
    serde_json::from_str(&record.assets).map_err(invalid)
}

/// 所有组件均验签通过后才可将暂存目录切换到正式位置。
struct Verified {
    stage: TempDir,
    metadata: ReleaseMetadata,
    entries: Vec<UpgradeAsset>,
}

/// 对签名保护的文件逐一检查，拒绝重复条目及意外的目录层级。
fn verify(package: Package, root: &Path) -> ApiResult<Verified> {
    let Package {
        file,
        names,
        checksum,
        signature,
        channel,
    } = package;
    let bytes = std::fs::read(file.path()).map_err(ApiError::Io)?;
    let expected = parse_checksum_text(&checksum, &names.package).map_err(invalid)?;
    let digest = verify_sha256(&bytes, &expected).map_err(invalid)?;
    verify_release_signature(&bytes, &signature).map_err(invalid)?;
    let prefix = format!("veydeck-{}/", names.version);
    let mut archive = tar::Archive::new(GzDecoder::new(bytes.as_slice()).take(512 * 1024 * 1024));
    let mut files = HashMap::new();
    for item in archive.entries().map_err(invalid)? {
        let mut item = item.map_err(invalid)?;
        if item.header().entry_type().is_dir() {
            continue;
        }
        let path = item.path().map_err(invalid)?.to_string_lossy().into_owned();
        let name = path
            .strip_prefix(&prefix)
            .ok_or_else(|| invalid("unexpected release directory"))?;
        if !item.header().entry_type().is_file()
            || files.len() >= 64
            || files.contains_key(name)
            || item.size() > PACKAGE_LIMIT
        {
            return Err(invalid("duplicate or invalid release entry"));
        }
        let mut data = Vec::new();
        item.read_to_end(&mut data).map_err(invalid)?;
        files.insert(name.to_owned(), data);
    }
    let read = |name: &str| {
        files
            .get(name)
            .map(Vec::as_slice)
            .ok_or_else(|| invalid(format!("missing {name}")))
    };
    let text = |name: &str| std::str::from_utf8(read(name)?).map_err(invalid);
    let json = read("release.json")?;
    verify_release_signature(json, text("release.json.sig")?).map_err(invalid)?;
    let mut metadata: ReleaseMetadata = serde_json::from_slice(json).map_err(invalid)?;
    if metadata.version != names.version
        || metadata.target_triple != names.target_triple
        || metadata.channel != channel
    {
        return Err(invalid("signed metadata differs from release"));
    }
    let versions = &mut metadata.compatibility.supported_suite_contract_versions;
    validate_supported_suite_contract_versions(versions)?;
    versions.sort_unstable();
    let staging = root.join(".staging");
    std::fs::create_dir_all(&staging).map_err(ApiError::Io)?;
    let stage = tempfile::tempdir_in(staging).map_err(ApiError::Io)?;
    let entry = |name: &str, size: usize, digest: String, sig: &str, component: Option<String>| {
        UpgradeAsset {
            name: name.into(),
            download_url: format!("cache://{}/{}/{name}", names.version, names.target_triple),
            target_triple: Some(names.target_triple.clone()),
            component,
            size: Some(size as i64),
            content_type: Some("application/gzip".into()),
            sha256: Some(digest),
            signature_name: Some(format!("{name}.sig")),
            signature_status: Some("verified".into()),
            signature_sha256: Some(compute_sha256_hex(sig.as_bytes())),
        }
    };
    let mut entries = vec![entry(&names.package, bytes.len(), digest, &signature, None)];
    for (component, binary) in [
        (COMPONENT_CONTROLLER, "veydeck"),
        (COMPONENT_AGENT, "veydeck-agent"),
    ] {
        let part = component_artifact_names(component, &names.target_triple).map_err(invalid)?;
        let data = read(&part.artifact)?;
        let expected =
            parse_checksum_text(text(&part.checksum)?, &part.artifact).map_err(invalid)?;
        let hash = verify_sha256(data, &expected).map_err(invalid)?;
        let sig = text(&part.signature)?;
        verify_release_signature(data, sig).map_err(invalid)?;
        let executable = extract_named_file_from_tar_gz(data, binary).map_err(invalid)?;
        veydeck_upgrade::target_triple::validate_binary_platform(&executable, &names.target_triple)
            .map_err(invalid)?;
        let dir = stage.path().join(component);
        std::fs::create_dir(&dir).map_err(ApiError::Io)?;
        for filename in [&part.artifact, &part.checksum, &part.signature] {
            std::fs::write(dir.join(filename), read(filename)?).map_err(ApiError::Io)?;
        }
        entries.push(entry(
            &part.artifact,
            data.len(),
            hash,
            sig,
            Some(component.into()),
        ));
    }
    Ok(Verified {
        stage,
        metadata,
        entries,
    })
}

/// 以完整包为单位汇总检查状态，不将附件存在等同于验签成功。
pub(super) fn status(entries: &[UpgradeAsset]) -> String {
    let mut states = entries
        .iter()
        .filter(|a| a.component.is_none() && a.target_triple.is_some())
        .map(|a| a.signature_status.as_deref().unwrap_or("unknown"))
        .peekable();
    if states.peek().is_none() {
        return "missing".into();
    }
    let states = states.collect::<HashSet<_>>();
    for state in ["failed", "missing", "unknown"] {
        if states.contains(state) {
            return state.into();
        }
    }
    "verified".into()
}

/// 已经提交的组件目录在数据库提交失败时按相反顺序恢复。
#[derive(Default)]
struct Promotion(Vec<(PathBuf, PathBuf)>);
impl Drop for Promotion {
    fn drop(&mut self) {
        for (dest, backup) in self.0.iter().rev() {
            let _ = std::fs::remove_dir_all(dest);
            if backup.exists()
                && let Err(err) = std::fs::rename(backup, dest)
            {
                tracing::error!(%err,?dest,"Failed to restore upgrade cache");
            }
        }
    }
}

/// 先验证整个版本包及版本间约束，再切换两个组件，最后提交唯一版本记录。
async fn import(
    pool: &DbPool,
    mut record: UpgradeReleaseRecord,
    package: Package,
) -> ApiResult<UpgradeReleaseRecord> {
    let platform = package.names.target_triple.clone();
    let version = record.version.clone();
    let expected_channel = if Version::parse(&version).map_err(invalid)?.pre.is_empty() {
        "stable"
    } else {
        "prerelease"
    };
    if package.channel != expected_channel {
        return Err(invalid("channel does not match release version"));
    }
    let root = PathBuf::from(&crate::config::get().upgrade.download_cache_dir);
    let mut existing = assets(&record)?;
    let checked = tokio::task::spawn_blocking(move || verify(package, &root))
        .await
        .map_err(invalid)?;
    let Verified {
        stage,
        metadata,
        mut entries,
    } = match checked {
        Ok(result) => result,
        Err(err) => {
            if !existing.iter().any(|a| {
                a.target_triple.as_deref() == Some(&platform)
                    && a.signature_status.as_deref() == Some("verified")
            }) {
                for a in existing
                    .iter_mut()
                    .filter(|a| a.target_triple.as_deref() == Some(&platform))
                {
                    a.signature_status = Some("failed".into());
                }
                record.assets = serde_json::to_string(&existing).map_err(invalid)?;
                record.checksum_status = "failed".into();
                record.signature_status = "failed".into();
                upsert_release(pool, &record).await?;
            }
            tracing::warn!(%version,%platform,%err,"Release verification failed");
            return Err(err);
        }
    };
    let contracts =
        serde_json::to_string(&metadata.compatibility.supported_suite_contract_versions)
            .map_err(invalid)?;
    if record.supported_suite_contract_versions != "[]"
        && (record.supported_suite_contract_versions != contracts
            || record.suite_entry_https != metadata.compatibility.suite_entry_https
            || record.channel != metadata.channel)
    {
        return Err(invalid(
            "inconsistent compatibility across release platforms",
        ));
    }
    if let Some(old) = existing.iter().find(|a| a.name == entries[0].name) {
        if old.sha256.is_some()
            && (old.sha256 != entries[0].sha256
                || old.signature_sha256 != entries[0].signature_sha256)
        {
            return Err(invalid(
                "release content or signature changed for the same version and architecture",
            ));
        }
        // 相同三件套再次上传不更新记录或替换有效文件；损坏的缓存仍可原样修复。
        if record.source == "upload"
            && old.sha256.is_some()
            && read_component(&record, COMPONENT_CONTROLLER, &platform)
                .await
                .is_ok()
            && read_component(&record, COMPONENT_AGENT, &platform)
                .await
                .is_ok()
        {
            return Ok(record);
        }
        entries[0].download_url.clone_from(&old.download_url);
    }
    existing.retain(|a| a.target_triple.as_deref() != Some(&platform));
    existing.extend(entries);
    record.assets = serde_json::to_string(&existing).map_err(invalid)?;
    record.channel = metadata.channel;
    record.supported_suite_contract_versions = contracts;
    record.suite_entry_https = metadata.compatibility.suite_entry_https;
    record.checksum_status = status(&existing);
    record.signature_status = record.checksum_status.clone();
    if record.source == "upload" {
        record.published_at = metadata.published_at;
    }
    record.synced_at = Utc::now().to_rfc3339();
    let mut rollback = Promotion::default();
    for component in [COMPONENT_CONTROLLER, COMPONENT_AGENT] {
        let dest = artifact_cache_dir(&version, component, &platform);
        let backup = stage.path().join(format!("{component}.old"));
        std::fs::create_dir_all(dest.parent().expect("component directory"))
            .map_err(ApiError::Io)?;
        if dest.exists() {
            std::fs::rename(&dest, &backup).map_err(ApiError::Io)?;
        }
        rollback.0.push((dest.clone(), backup));
        std::fs::rename(stage.path().join(component), dest).map_err(ApiError::Io)?;
    }
    upsert_release(pool, &record).await?;
    rollback.0.clear();
    Ok(record)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// GitHub 文件名只证明三件套可供下载，不能代替内容验签。
    #[test]
    fn catalog_requires_actual_verification() {
        let names = release_package_names("1.0.0", current_target_triple()).unwrap();
        let asset = |name: String| GithubAsset {
            name,
            browser_download_url: "https://example.invalid".into(),
            size: None,
            content_type: None,
        };
        let missing = collect_release_package_assets("1.0.0", vec![asset(names.package.clone())]);
        assert_eq!(status(&missing), "missing");
        let available = collect_release_package_assets(
            "1.0.0",
            vec![
                asset(names.package),
                asset(names.checksum),
                asset(names.signature),
            ],
        );
        assert_eq!(status(&available), "unknown");
        assert!(available[0].sha256.is_none());
    }

    /// 用隔离目录中的正式三件套验证导入、组件分发与损坏缓存阻断。
    #[tokio::test]
    #[ignore = "requires VEYDECK_TEST_PACKAGE and an empty isolated VEYDECK_DEV_HOME"]
    async fn signed_native_release_round_trip() {
        let home = PathBuf::from(std::env::var_os("VEYDECK_DEV_HOME").unwrap());
        assert_eq!(home.read_dir().unwrap().count(), 0);
        assert_eq!(
            PathBuf::from(&crate::config::get().upgrade.download_cache_dir),
            home.join("cache/releases")
        );
        let path = PathBuf::from(std::env::var_os("VEYDECK_TEST_PACKAGE").unwrap());
        let names =
            release_package_names(env!("CARGO_PKG_VERSION"), current_target_triple()).unwrap();
        assert_eq!(path.file_name().unwrap(), names.package.as_str());
        let package = || {
            let file = NamedTempFile::new().unwrap();
            std::fs::copy(&path, file.path()).unwrap();
            Package {
                file,
                names: names.clone(),
                channel: if names.version.contains('-') {
                    "prerelease"
                } else {
                    "stable"
                }
                .into(),
                checksum: std::fs::read_to_string(path.with_file_name(&names.checksum)).unwrap(),
                signature: std::fs::read_to_string(path.with_file_name(&names.signature)).unwrap(),
            }
        };
        let pool = crate::test_support::setup_test_db().await;
        let mut corrupt = package();
        corrupt.checksum = "0".repeat(64);
        assert!(import(&pool, new_upload(&corrupt), corrupt).await.is_err());
        let failed = get_release_by_version(&pool, &names.version)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(failed.checksum_status, "failed");
        assert!(assets(&failed).unwrap().is_empty());
        let first = package();
        let record = import(&pool, failed, first).await.unwrap();
        assert_eq!(record.signature_status, "verified");
        let second = import(&pool, record.clone(), package()).await.unwrap();
        assert_eq!(second.release_id, record.release_id);
        assert_eq!(second.synced_at, record.synced_at);
        assert_eq!(assets(&second).unwrap().len(), 3);
        let mut invalid = package();
        invalid.signature.clear();
        assert!(import(&pool, record.clone(), invalid).await.is_err());
        let checked = prepare_platform(&pool, &names.version, &names.target_triple)
            .await
            .unwrap();
        let agent = read_component(&checked, COMPONENT_AGENT, &names.target_triple)
            .await
            .unwrap();
        std::fs::write(agent.path, b"damaged").unwrap();
        assert!(
            prepare_platform(&pool, &names.version, &names.target_triple)
                .await
                .is_err()
        );
    }
}
