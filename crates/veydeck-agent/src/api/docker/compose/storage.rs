//! Compose 存储目录选择、导入及创建时的文件保护。

use super::*;
use sha2::{Digest, Sha256};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::sync::{LazyLock, Mutex};
use tokio::io::AsyncReadExt;

const IMPORT_NAMES: [&str; 2] = [COMPOSE_FILE_NAME, "docker-compose.yaml"];
static PENDING: LazyLock<Mutex<HashMap<String, PathBuf>>> = LazyLock::new(Mutex::default);

/// 在后台创建任务结束前独占项目名和目录。
pub(super) struct Reservation(String);

impl Reservation {
    /// 防止同一项目或有重叠目录的创建任务并发执行。
    pub(super) fn acquire(name: &str, directory: &FsPath) -> ApiResult<Self> {
        let mut pending = PENDING.lock().unwrap();
        if pending.contains_key(name) || pending.values().any(|path| overlaps(path, directory)) {
            return Err(conflict(
                "Docker project name or directory is already in use",
            ));
        }
        pending.insert(name.to_owned(), directory.to_owned());
        Ok(Self(name.to_owned()))
    }
}

impl Drop for Reservation {
    fn drop(&mut self) {
        PENDING.lock().unwrap().remove(&self.0);
    }
}

/// 目录探测及文件导入参数。
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(in crate::api::docker) struct StorageQuery {
    compose_dir: String,
    file_name: Option<String>,
}

/// 检查可用目录，只提供受支持的配置文件名与覆盖状态。
pub(in crate::api::docker) async fn inspect(
    State(state): State<Arc<AppState>>,
    Query(query): Query<StorageQuery>,
) -> ApiResult<Response> {
    let directory = selected_directory(&state, &query.compose_dir).await?;
    let original = original_config(&directory).await?;
    let mut files = Vec::new();
    for name in IMPORT_NAMES {
        match tokio::fs::symlink_metadata(directory.join(name)).await {
            Ok(metadata) if metadata.is_file() => files.push(name),
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
    }
    Ok(ApiResponse::success_with_raw(
        "Compose storage inspected",
        serde_json::json!({
            "composeDir": directory,
            "files": files,
            "composeFileRevision": original.as_ref().map(Original::revision),
        }),
    )
    .into_response())
}

/// 在用户选择导入后读取受支持的配置文件。
pub(in crate::api::docker) async fn import(
    State(state): State<Arc<AppState>>,
    Query(query): Query<StorageQuery>,
) -> ApiResult<Response> {
    let name = query
        .file_name
        .as_deref()
        .filter(|name| IMPORT_NAMES.contains(name))
        .ok_or_else(|| ApiError::validation("Unsupported Compose file name"))?;
    let directory = selected_directory(&state, &query.compose_dir).await?;
    let file = read_config(&directory.join(name))
        .await?
        .ok_or_else(|| ApiError::validation("Compose file is no longer available"))?;
    let compose_yaml = String::from_utf8(file.bytes)
        .map_err(|_| ApiError::validation("Compose file must be encoded as UTF-8"))?;
    Ok((
        [(axum::http::header::CACHE_CONTROL, "no-store")],
        ApiResponse::success_with_raw(
            "Compose configuration imported",
            serde_json::json!({ "composeYaml": compose_yaml }),
        ),
    )
        .into_response())
}

/// 判断路径是否相同或互为祖先。
fn overlaps(left: &FsPath, right: &FsPath) -> bool {
    left.starts_with(right) || right.starts_with(left)
}

/// 拒绝占用其他项目及平台保护范围的目录。
pub(super) async fn check_registered(state: &AppState, directory: &FsPath) -> ApiResult<()> {
    let existing =
        sqlx::query_scalar::<_, String>("SELECT compose_dir FROM docker_compose_projects")
            .fetch_all(&state.metadata_db)
            .await?;
    for path in existing {
        let path = PathBuf::from(path);
        let normalized = tokio::fs::canonicalize(&path).await.unwrap_or(path);
        if overlaps(directory, &normalized) {
            return Err(conflict(
                "Compose storage overlaps an existing project directory",
            ));
        }
    }
    Ok(())
}

/// 解析当前节点上的用户目录并检查保护范围。
pub(super) async fn selected_directory(state: &AppState, value: &str) -> ApiResult<PathBuf> {
    let input = crate::services::files::normalize_absolute_path(value)?;
    let directory = tokio::fs::canonicalize(input)
        .await
        .map_err(|_| ApiError::validation("Compose storage directory is not accessible"))?;
    if !tokio::fs::metadata(&directory).await?.is_dir()
        || directory.parent().is_none()
        || directory.to_str().is_none()
    {
        return Err(ApiError::validation("Invalid Compose storage directory"));
    }
    let config_file = config::config_path();
    let mut protected = vec![
        config::db_dir(),
        config::script_run_dir(),
        config::suite_root_dir(),
        config::suite_resource_root_dir(),
    ];
    protected.extend(config_file.parent().map(FsPath::to_owned));
    protected.push(config_file);
    protected.extend(
        [
            "/etc",
            "/proc",
            "/sys",
            "/dev",
            "/run",
            "/usr",
            "/boot",
            "/var/lib/docker",
        ]
        .map(PathBuf::from),
    );
    for path in protected {
        let resolved = tokio::fs::canonicalize(&path).await.unwrap_or(path);
        if overlaps(&directory, &resolved) {
            return Err(ApiError::validation(
                "Compose storage overlaps a protected directory",
            ));
        }
    }
    let directory_c = std::ffi::CString::new(directory.as_os_str().as_encoded_bytes())
        .map_err(|_| ApiError::validation("Invalid Compose storage directory"))?;
    // SAFETY: 路径是以 NUL 结尾的有效 C 字符串，系统调用不会保留指针。
    let writable = unsafe {
        libc::faccessat(
            libc::AT_FDCWD,
            directory_c.as_ptr(),
            libc::W_OK | libc::X_OK,
            libc::AT_EACCESS,
        )
    } == 0;
    if !writable {
        return Err(ApiError::validation(
            "Compose storage directory is not writable",
        ));
    }
    check_registered(state, &directory).await?;

    Ok(directory)
}

/// 即使平台登记已清除，也保护仍有 Compose 容器使用的项目目录。
pub(super) async fn ensure_docker_directory_unused(
    state: &AppState,
    directory: &FsPath,
) -> ApiResult<()> {
    const WORK_DIR_LABEL: &str = "com.docker.compose.project.working_dir";
    let filters = HashMap::from([("label".to_string(), vec![WORK_DIR_LABEL.to_string()])]);
    let options = query_parameters::ListContainersOptionsBuilder::new()
        .all(true)
        .filters(&filters)
        .build();
    for container in state
        .docker_client()
        .await?
        .list_containers(Some(options))
        .await?
    {
        let Some(path) = container
            .labels
            .as_ref()
            .and_then(|labels| labels.get(WORK_DIR_LABEL))
        else {
            continue;
        };
        let path = PathBuf::from(path);
        if path.is_absolute() {
            let resolved = tokio::fs::canonicalize(&path).await.unwrap_or(path);
            if overlaps(directory, &resolved) {
                return Err(ApiError::conflict(
                    ErrorCode::DockerProjectInUse,
                    "Existing Compose containers still use this storage directory",
                ));
            }
        }
    }
    Ok(())
}

/// 检查阶段读取的标准文件及其原权限。
pub(super) struct Original {
    bytes: Vec<u8>,
    mode: u32,
    identity: (u64, u64, i64, i64),
}

impl Original {
    /// 将文件内容与身份绑定，用于识别检查后发生的变更。
    pub(super) fn revision(&self) -> String {
        let mut digest = Sha256::new();
        digest.update(format!("{:?}", self.identity));
        digest.update(&self.bytes);
        format!("{:x}", digest.finalize())
    }
}

/// 有界读取配置或内部快照，拒绝符号链接和硬链接。
pub(super) async fn read_config(path: &FsPath) -> ApiResult<Option<Original>> {
    let file = match tokio::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .await
    {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => {
            return Err(ApiError::validation(format!(
                "Cannot open Compose file: {error}"
            )));
        }
    };
    let metadata = file.metadata().await?;
    if !metadata.is_file() || metadata.nlink() != 1 {
        return Err(ApiError::validation(
            "Compose file must be a regular file without hard links",
        ));
    }
    let mut bytes = Vec::new();
    file.take(MAX_COMPOSE_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .await?;
    if bytes.len() > MAX_COMPOSE_BYTES {
        return Err(ApiError::validation(
            "Compose configuration must not exceed 1 MiB",
        ));
    }
    Ok(Some(Original {
        bytes,
        mode: metadata.mode() & 0o777,
        identity: (
            metadata.dev(),
            metadata.ino(),
            metadata.ctime(),
            metadata.ctime_nsec(),
        ),
    }))
}

/// 读取可能需要覆盖或恢复的标准文件。
pub(super) async fn original_config(directory: &FsPath) -> ApiResult<Option<Original>> {
    read_config(&directory.join(COMPOSE_FILE_NAME)).await
}

/// 在项目目录内用独立临时文件原子替换配置。
pub(super) async fn write_config(
    path: &FsPath,
    content: &[u8],
    mode: Option<u32>,
) -> ApiResult<()> {
    stage_config(path, content, mode, false).await
}

/// 创建新配置，目录中并发出现同名文件时保留该文件。
pub(super) async fn create_config(path: &FsPath, content: &[u8]) -> ApiResult<()> {
    stage_config(path, content, None, true).await
}

/// 暂存文件后，以原子操作写入标准路径。
async fn stage_config(
    path: &FsPath,
    content: &[u8],
    mode: Option<u32>,
    exclusive: bool,
) -> ApiResult<()> {
    let temporary = path.with_extension(format!("tmp-{}", Uuid::new_v4()));
    let mut file = tokio::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&temporary)
        .await?;
    let result = async {
        file.write_all(content).await?;
        if let Some(mode) = mode {
            file.set_permissions(std::fs::Permissions::from_mode(mode))
                .await?;
        }
        file.sync_all().await?;
        if exclusive {
            tokio::fs::hard_link(&temporary, path).await
        } else {
            tokio::fs::rename(&temporary, path).await
        }
    }
    .await;
    if exclusive || result.is_err() {
        let _ = tokio::fs::remove_file(&temporary).await;
    }
    Ok(result?)
}

/// 恢复创建前的标准文件，或删除本次新建的文件。
pub(super) async fn restore(path: &FsPath, original: Option<&Original>) -> ApiResult<()> {
    if let Some(original) = original {
        write_config(path, &original.bytes, Some(original.mode)).await
    } else {
        remove_file(path).await
    }
}

/// 清理平台生成的文件，允许文件已经不存在。
pub(super) async fn remove_file(path: &FsPath) -> ApiResult<()> {
    match tokio::fs::remove_file(path).await {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.into()),
    }
}

/// 返回存储冲突。
pub(super) fn conflict(message: &'static str) -> ApiError {
    ApiError::conflict(ErrorCode::DockerProjectAlreadyExists, message)
}

/// 只移除登记及平台内部快照，登记失败时归还临时移走的快照。
pub(super) async fn unregister_project(
    pool: &crate::state::DbPool,
    name: &str,
    directory: &FsPath,
) -> ApiResult<Option<String>> {
    let snapshot = directory.join(docker_projects::APPLIED_COMPOSE_FILE_NAME);
    let staged = directory.join(format!(".applied-compose.removing-{}", Uuid::new_v4()));
    let has_snapshot = match tokio::fs::symlink_metadata(&snapshot).await {
        Ok(metadata) if metadata.is_file() => {
            tokio::fs::rename(&snapshot, &staged).await?;
            true
        }
        Ok(_) => {
            return Err(ApiError::validation(
                "Managed Compose snapshot must be a regular file",
            ));
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
        Err(error) => return Err(error.into()),
    };
    if let Err(error) = sqlx::query("DELETE FROM docker_compose_projects WHERE name = ?1")
        .bind(name)
        .execute(pool)
        .await
    {
        if has_snapshot && let Err(restore_error) = tokio::fs::rename(&staged, &snapshot).await {
            return Err(ApiError::internal(format!(
                "Could not unregister project: {error}; snapshot retained at {}: {restore_error}",
                staged.display()
            )));
        }
        return Err(error.into());
    }
    let warning = if has_snapshot {
        remove_file(&staged).await.err().map(|error| {
            format!(
                "Could not remove managed Compose snapshot at {}: {error}",
                staged.display()
            )
        })
    } else {
        None
    };
    Ok(warning)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 持有隔离测试目录，测试结束后清理。
    struct Directory(PathBuf);

    impl Directory {
        /// 创建独立目录，避免修改其他项目的配置。
        async fn create() -> Self {
            let path = std::env::temp_dir().join(format!("veydeck-compose-{}", Uuid::new_v4()));
            tokio::fs::create_dir(&path).await.unwrap();
            Self(tokio::fs::canonicalize(path).await.unwrap())
        }
    }

    impl Drop for Directory {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// 模拟用户目录，验证候选文件、占用检查及回滚行为。
    #[tokio::test]
    async fn selected_storage_only_imports_standard_yaml_names() {
        let dir = Directory::create().await;
        let state = Arc::new(crate::test_support::setup_test_state().await);
        for file in [
            "compose.yaml",
            "docker-compose.yaml",
            "123.yaml",
            "compose.yml",
            "docker-compose.yml",
        ] {
            let path = dir.0.join(file);
            tokio::fs::write(path, file).await.unwrap();
        }
        let snapshot = dir.0.join(docker_projects::APPLIED_COMPOSE_FILE_NAME);
        tokio::fs::write(&snapshot, "existing snapshot")
            .await
            .unwrap();
        let compose_dir = dir.0.to_str().unwrap().to_owned();
        let response = inspect(
            State(Arc::clone(&state)),
            Query(StorageQuery {
                compose_dir: compose_dir.clone(),
                file_name: None,
            }),
        )
        .await
        .unwrap();
        let body = axum::body::to_bytes(response.into_body(), 8192)
            .await
            .unwrap();
        let data: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(data["data"]["files"], serde_json::json!(IMPORT_NAMES));
        let original = original_config(&dir.0).await.unwrap().unwrap();
        assert_eq!(data["data"]["composeFileRevision"], original.revision());

        let imported = import(
            State(Arc::clone(&state)),
            Query(StorageQuery {
                compose_dir: compose_dir.clone(),
                file_name: Some(COMPOSE_FILE_NAME.into()),
            }),
        )
        .await
        .unwrap();
        let body = axum::body::to_bytes(imported.into_body(), 8192)
            .await
            .unwrap();
        let data: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(data["data"]["composeYaml"], COMPOSE_FILE_NAME);
        assert_eq!(
            tokio::fs::read_to_string(&snapshot).await.unwrap(),
            "existing snapshot"
        );

        let rejected = import(
            State(Arc::clone(&state)),
            Query(StorageQuery {
                compose_dir: compose_dir.clone(),
                file_name: Some("compose.yml".into()),
            }),
        )
        .await;
        assert!(rejected.is_err());
        let replacement = dir.0.join(COMPOSE_FILE_NAME);
        write_config(&replacement, b"replacement", None)
            .await
            .unwrap();
        assert_ne!(
            original_config(&dir.0).await.unwrap().unwrap().revision(),
            original.revision()
        );
        restore(&replacement, Some(&original)).await.unwrap();
        assert_eq!(
            tokio::fs::read(&replacement).await.unwrap(),
            b"compose.yaml"
        );

        let reservation = Reservation::acquire("one-storage", &dir.0).unwrap();
        assert!(Reservation::acquire("two-storage", &dir.0.join("nested")).is_err());
        drop(reservation);
        sqlx::query("INSERT INTO docker_compose_projects (name,compose_dir,management_kind) VALUES ('registered',?,'custom')")
            .bind(&compose_dir).execute(&state.metadata_db).await.unwrap();
        assert!(selected_directory(&state, &compose_dir).await.is_err());

        tokio::fs::remove_file(&replacement).await.unwrap();
        tokio::fs::symlink(dir.0.join("123.yaml"), &replacement)
            .await
            .unwrap();
        assert!(original_config(&dir.0).await.is_err());
        tokio::fs::remove_file(&replacement).await.unwrap();
        tokio::fs::hard_link(dir.0.join("123.yaml"), &replacement)
            .await
            .unwrap();
        assert!(original_config(&dir.0).await.is_err());
    }

    /// 登记移除失败时恢复平台快照，成功时保留用户文件。
    #[tokio::test]
    async fn unregister_preserves_user_files_and_restores_snapshot_on_failure() {
        let root = Directory::create().await;
        let directory = root.0.join("project");
        tokio::fs::create_dir(&directory).await.unwrap();
        let state = crate::test_support::setup_test_state().await;
        let pool = &state.metadata_db;
        sqlx::query(
            "INSERT INTO docker_compose_projects (name,compose_dir,management_kind)
             VALUES ('project',?,'custom')",
        )
        .bind(directory.to_str().unwrap())
        .execute(pool)
        .await
        .unwrap();

        for name in [
            COMPOSE_FILE_NAME,
            docker_projects::APPLIED_COMPOSE_FILE_NAME,
            "data",
        ] {
            tokio::fs::write(directory.join(name), name).await.unwrap();
        }
        assert!(check_registered(&state, &directory).await.is_err());

        sqlx::query(
            "CREATE TRIGGER fail_unregister BEFORE DELETE ON docker_compose_projects
             WHEN OLD.name = 'project' BEGIN SELECT RAISE(ABORT, 'test rollback'); END",
        )
        .execute(pool)
        .await
        .unwrap();
        assert!(
            unregister_project(pool, "project", &directory)
                .await
                .is_err()
        );
        assert!(
            directory
                .join(docker_projects::APPLIED_COMPOSE_FILE_NAME)
                .is_file()
        );
        assert!(check_registered(&state, &directory).await.is_err());
        sqlx::query("DROP TRIGGER fail_unregister")
            .execute(pool)
            .await
            .unwrap();

        assert_eq!(
            unregister_project(pool, "project", &directory)
                .await
                .unwrap(),
            None
        );
        assert!(check_registered(&state, &directory).await.is_ok());
        assert_eq!(
            tokio::fs::read_to_string(directory.join(COMPOSE_FILE_NAME))
                .await
                .unwrap(),
            COMPOSE_FILE_NAME
        );
        assert_eq!(
            tokio::fs::read_to_string(directory.join("data"))
                .await
                .unwrap(),
            "data"
        );
        assert!(
            !directory
                .join(docker_projects::APPLIED_COMPOSE_FILE_NAME)
                .exists()
        );
    }

    /// 通过实际 Docker Engine 验证创建、环境变量、绑定目录及移除。
    #[tokio::test]
    #[ignore = "requires a local Docker Engine, Compose, and a preloaded nginx:latest"]
    async fn selected_storage_deploys_and_preserves_user_files() {
        let dir = Directory::create().await;
        let state = Arc::new(crate::test_support::setup_test_state().await);
        let docker = Arc::new(bollard::Docker::connect_with_local_defaults().unwrap());
        docker
            .inspect_image(
                "nginx:latest",
                None::<bollard::query_parameters::InspectImageOptions>,
            )
            .await
            .unwrap();
        *state.docker.write().await = Some(Arc::clone(&docker));
        let name = format!("vdkstorage-{}", Uuid::new_v4().simple());
        let context = DockerOperationContext::system("test");
        tokio::fs::create_dir(dir.0.join("data")).await.unwrap();
        tokio::fs::write(dir.0.join("data/preserved.txt"), "keep")
            .await
            .unwrap();
        tokio::fs::write(dir.0.join(".env"), "IMAGE=nginx:latest\n")
            .await
            .unwrap();
        let yaml = "services:\n  web:\n    image: ${IMAGE:?missing Image}\n    volumes:\n      - ./data:/data:ro\n      - persisted:/persisted\nvolumes:\n  persisted: {}\n";
        tokio::fs::write(dir.0.join("docker-compose.yaml"), yaml)
            .await
            .unwrap();
        tokio::fs::write(dir.0.join(COMPOSE_FILE_NAME), "original")
            .await
            .unwrap();
        let snapshot = dir.0.join(docker_projects::APPLIED_COMPOSE_FILE_NAME);
        tokio::fs::write(&snapshot, "old snapshot").await.unwrap();
        let original = original_config(&dir.0).await.unwrap().unwrap();
        let failing_yaml =
            format!("{yaml}networks:\n  default:\n    external: true\n    name: {name}-missing\n");
        let failing = create_project(
            State(Arc::clone(&state)),
            context.clone(),
            Json(docker::DockerProjectCreateRequest {
                name: name.clone(),
                compose_yaml: failing_yaml,
                compose_dir: dir.0.to_str().unwrap().to_owned(),
                compose_file_revision: Some(original.revision()),
            }),
        )
        .await
        .unwrap();
        let failure = wait_for_task(&state, failing).await;
        assert_eq!(
            failure.status,
            docker::DockerProjectTaskStatus::Failed,
            "{failure:?}"
        );
        assert!(
            failure
                .error_summary
                .as_deref()
                .is_some_and(|error| error.contains("external")),
            "{failure:?}"
        );
        assert_eq!(
            tokio::fs::read_to_string(dir.0.join(COMPOSE_FILE_NAME))
                .await
                .unwrap(),
            "original"
        );
        assert_eq!(
            tokio::fs::read_to_string(&snapshot).await.unwrap(),
            "old snapshot"
        );
        let original = original_config(&dir.0).await.unwrap().unwrap();
        let response = create_project(
            State(Arc::clone(&state)),
            context.clone(),
            Json(docker::DockerProjectCreateRequest {
                name: name.clone(),
                compose_yaml: yaml.to_owned(),
                compose_dir: dir.0.to_str().unwrap().to_owned(),
                compose_file_revision: Some(original.revision()),
            }),
        )
        .await
        .unwrap();
        let task = wait_for_task(&state, response).await;
        let mounts = if task.status == docker::DockerProjectTaskStatus::Succeeded {
            assert_eq!(tokio::fs::read_to_string(&snapshot).await.unwrap(), yaml);
            let occupied = ensure_docker_directory_unused(&state, &dir.0)
                .await
                .unwrap_err();
            assert_eq!(occupied.code, ErrorCode::DockerProjectInUse);
            let record = load_project_record(&state, &name).await.unwrap();
            assert_eq!(FsPath::new(&record.compose_dir), dir.0);
            let containers = list_project_containers(&state, &name).await.unwrap();
            let mounts = containers
                .into_iter()
                .next()
                .unwrap()
                .mounts
                .unwrap_or_default();
            let mut stop = Command::new("docker");
            assert!(
                stop.args(["compose", "-p", &name, "-f"])
                    .arg(dir.0.join(COMPOSE_FILE_NAME))
                    .args(["stop", "-t", "1"])
                    .status()
                    .await
                    .unwrap()
                    .success()
            );
            let removed = wait_for_task(
                &state,
                remove_project(State(Arc::clone(&state)), context, Path(name.clone()))
                    .await
                    .unwrap(),
            )
            .await;
            assert_eq!(
                removed.status,
                docker::DockerProjectTaskStatus::Succeeded,
                "{removed:?}"
            );
            mounts
        } else {
            Vec::new()
        };
        assert_eq!(
            task.status,
            docker::DockerProjectTaskStatus::Succeeded,
            "{task:?}"
        );
        assert!(
            mounts
                .iter()
                .any(|mount| mount.source.as_deref() == dir.0.join("data").to_str())
        );
        assert_eq!(
            tokio::fs::read_to_string(dir.0.join(COMPOSE_FILE_NAME))
                .await
                .unwrap(),
            yaml
        );
        assert!(
            !dir.0
                .join(docker_projects::APPLIED_COMPOSE_FILE_NAME)
                .exists()
        );
        assert!(
            list_project_containers(&state, &name)
                .await
                .unwrap()
                .is_empty()
        );
        assert!(load_project_record(&state, &name).await.is_err());
        assert_eq!(
            selected_directory(&state, dir.0.to_str().unwrap())
                .await
                .unwrap(),
            dir.0
        );
        assert_eq!(
            tokio::fs::read_to_string(dir.0.join("data/preserved.txt"))
                .await
                .unwrap(),
            "keep"
        );
        let volume = format!("{name}_persisted");
        docker.inspect_volume(&volume).await.unwrap();
        docker
            .remove_volume(&volume, None::<query_parameters::RemoveVolumeOptions>)
            .await
            .unwrap();
        assert!(dir.0.join(".env").is_file());
        assert_eq!(
            tokio::fs::read_to_string(dir.0.join("docker-compose.yaml"))
                .await
                .unwrap(),
            yaml
        );
    }

    /// 通过返回的任务 ID 等待实际后台操作结束。
    async fn wait_for_task(state: &AppState, response: Response) -> docker::DockerProjectTask {
        let body = axum::body::to_bytes(response.into_body(), 8192)
            .await
            .unwrap();
        let data: Value = serde_json::from_slice(&body).unwrap();
        let id = data["data"]["id"].as_str().unwrap();
        tokio::time::timeout(Duration::from_secs(40), async {
            loop {
                let task = docker_project_tasks::get(&state.metadata_db, id)
                    .await
                    .unwrap();
                if task.finished_at.is_some() {
                    return task;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .unwrap()
    }
}
