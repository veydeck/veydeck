//! 原地升级只切换套件程序。保留项目名、命名卷、外部数据和生命周期记录。
use super::*;
use tokio::fs;

/// 旧版本号用于拒绝过期指令，重复投递同一个目标只确认结果。
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(in crate::api::docker) struct Upgrade {
    from_version: String,
    target: SuiteInstallRequest,
}

/// 即使上游超时，已开始的切换也必须执行到提交或恢复完成。
pub(in crate::api::docker) async fn upgrade(
    State(state): State<Arc<AppState>>,
    _context: DockerOperationContext,
    Json(request): Json<Upgrade>,
) -> ApiResult<Response> {
    let result = tokio::spawn(async move {
        let project = &request.target.compose_project_name;
        validate_project_name(project)?;
        validate_id("instance_id", &request.target.instance_id)?;
        validate_agent_access(request.target.agent_access.as_ref())?;
        let _guard = suite_lifecycle::change_guard()?;
        let _lock = suite_lifecycle::project_guard(project).await;
        require_suite_docker(&state).await?;
        let result = switch(&state, &request).await;
        // 文件仍在备份目录时不能让主控解除升级锁，重试将再次执行恢复。
        if suite_project_dir(project)
            .with_file_name(format!(".{project}.previous"))
            .try_exists()?
        {
            return Err(ApiError::Internal("Suite recovery pending".into()));
        }
        Ok::<_, ApiError>(result)
    })
    .await
    .map_err(|e| ApiError::Internal(e.to_string()))??;
    let error = result.err().map(|e| e.to_string());
    Ok(ApiResponse::success_with_raw("Upgrade result", json!({"error":error})).into_response())
}

/// 只改写平台生成的挂载源。用户提供的 Compose 内容保持原样。
async fn relocate(stage: &FsPath, live: &FsPath) -> ApiResult<()> {
    for name in [entry_tls::OVERLAY, SUITE_RUNTIME_OVERRIDE_FILE] {
        let file = stage.join(name);
        if !file.try_exists()? {
            continue;
        }
        let mut doc: Value = serde_json::from_slice(&fs::read(&file).await?)
            .map_err(|e| ApiError::Internal(e.to_string()))?;
        if let Some(services) = doc["services"].as_object_mut() {
            for service in services.values_mut() {
                if let Some(mounts) = service.get_mut("volumes").and_then(Value::as_array_mut) {
                    for mount in mounts {
                        if let Some(source) = mount["source"].as_str()
                            && let Ok(relative) = FsPath::new(source).strip_prefix(stage)
                        {
                            mount["source"] = json!(live.join(relative));
                        }
                    }
                }
            }
        }
        atomic_write(&file, doc.to_string().as_bytes()).await?;
    }
    Ok(())
}

/// 仅允许可复用的显式命名卷和固定外部挂载；目录内的相对路径无法安全替换。
async fn storage(dir: &FsPath) -> ApiResult<Value> {
    let doc: Value = serde_yaml::from_slice(&fs::read(dir.join(COMPOSE_FILE_NAME)).await?)
        .map_err(|e| ApiError::BadRequest(e.to_string()))?;
    let mut mounts = serde_json::Map::new();
    if let Some(services) = doc["services"].as_object() {
        for (name, service) in services {
            if let Some(volumes) = service.get("volumes").and_then(Value::as_array) {
                for mount in volumes {
                    let source = mount
                        .as_str()
                        .and_then(|s| s.split_once(':').map(|v| v.0))
                        .or_else(|| mount["source"].as_str())
                        .unwrap_or_default();
                    if source.is_empty()
                        || source.starts_with('.')
                        || source.starts_with('~')
                        || source.starts_with('/')
                            && FsPath::new(source).starts_with(config::suite_root_dir())
                    {
                        return Err(ApiError::BadRequest("Unsupported suite data mount".into()));
                    }
                }
                mounts.insert(name.clone(), json!(volumes));
            }
        }
    }
    Ok(json!([doc["volumes"], mounts]))
}

/// 回滚不删除数据卷。先恢复旧文件，再按原运行意图拉起服务。
async fn restore(
    state: &Arc<AppState>,
    project: &str,
    live: &FsPath,
    backup: &FsPath,
    stage: &FsPath,
) -> ApiResult<()> {
    if live.try_exists()? {
        run_compose_command(
            project,
            &live.join(COMPOSE_FILE_NAME),
            &["down", "--remove-orphans"],
        )
        .await?;
        fs::rename(live, stage).await?;
    }
    fs::rename(backup, live).await?;
    apply_managed_suite(state, project).await
}

/// 备份目录存在说明上一次切换尚未提交。重试时先恢复，再校验实例身份。
async fn switch(state: &Arc<AppState>, request: &Upgrade) -> ApiResult<()> {
    let payload = &request.target;
    // 在清理暂存目录或恢复备份前拒绝不支持的版本对。下方再与实际安装版本核对。
    let parse = |version: &str| {
        semver::Version::parse(version)
            .map_err(|_| ApiError::BadRequest("Invalid suite version".into()))
    };
    if !veydeck_upgrade::suite::can_upgrade_suite(
        &parse(&request.from_version)?,
        &parse(&payload.version)?,
    ) {
        return Err(ApiError::BadRequest("Unsupported suite upgrade".into()));
    }
    let project = &payload.compose_project_name;
    let live = suite_project_dir(project);
    let stage = live.with_file_name(format!(".{project}.next"));
    let backup = live.with_file_name(format!(".{project}.previous"));
    let retired = live.with_file_name(format!(".{project}.retired"));
    for path in [&stage, &retired] {
        if path.try_exists()? {
            fs::remove_dir_all(path).await?
        }
    }
    if backup.try_exists()? {
        restore(state, project, &live, &backup, &stage).await?;
        if stage.try_exists()? {
            fs::remove_dir_all(&stage).await?
        }
    }
    let old = read_suite_metadata(project).await?;
    if old.instance_id != payload.instance_id || old.suite_id != payload.suite_id || !old.managed()
    {
        return Err(ApiError::BadRequest("Suite instance mismatch".into()));
    }
    if old.version == payload.version {
        return Ok(());
    }
    if old.version != request.from_version || json!(old.resources) != json!(payload.resources) {
        return Err(ApiError::BadRequest(
            "Suite source or resources changed".into(),
        ));
    }
    let result = async {
        let next = prepare_release(state, payload, &stage).await?;
        if !next.managed() || storage(&live).await? != storage(&stage).await? {
            return Err(ApiError::BadRequest(
                "Suite storage changed; manual migration required".into(),
            ));
        }
        relocate(&stage, &live).await?;
        run_compose_command(
            project,
            &live.join(COMPOSE_FILE_NAME),
            &["down", "--remove-orphans"],
        )
        .await?;
        fs::rename(&live, &backup).await?;
        fs::rename(&stage, &live).await?;
        apply_managed_suite(state, project).await?;
        fs::rename(&backup, &retired).await?;
        Ok::<_, ApiError>(())
    }
    .await;
    if result.is_err() {
        let recovery = if backup.try_exists()? {
            restore(state, project, &live, &backup, &stage).await
        } else {
            apply_managed_suite(state, project).await
        };
        if let Err(error) = recovery {
            return Err(ApiError::Internal(format!(
                "Suite recovery failed: {error}"
            )));
        }
    }
    for path in [&stage, &retired] {
        if path.exists()
            && let Err(error) = fs::remove_dir_all(path).await
        {
            tracing::warn!(project,%error,"Suite cleanup deferred")
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 用隔离项目验证真实入口探测、数据卷、回滚和重复提交。
    #[tokio::test]
    #[ignore = "requires isolated VEYDECK_DEV_HOME and Docker with the packet image"]
    async fn docker_upgrade_preserves_data_and_restores_failed_release() {
        let home = PathBuf::from(std::env::var("VEYDECK_DEV_HOME").unwrap());
        assert!(
            home.starts_with(std::env::temp_dir()) && config::suite_root_dir().starts_with(&home)
        );
        let state = Arc::new(crate::test_support::setup_test_state().await);
        let project = format!("veydeck-upgrade-{}", Uuid::new_v4().simple());
        let dir = suite_project_dir(&project);
        let compose = "services:\n  packet:\n    image: veydeck/packet:0.1.0-alpha.3\n    networks: [veydeck-suite-network]\n    volumes: [data:/data]\nvolumes:\n  data: {}\nnetworks:\n  veydeck-suite-network:\n    external: true\n";
        let mut payload=SuiteInstallRequest{
            adopt_retained_data:false,resources:None,instance_id:Uuid::new_v4().to_string(),
            suite_id:"veydeck.packet".into(),version:"1.0.0".into(),compose_project_name:project.clone(),compose_file:COMPOSE_FILE_NAME.into(),runtime_images:vec![],
            agent_access:None, files:vec![SuitePackageFile{path:COMPOSE_FILE_NAME.into(),content_base64:STANDARD.encode(compose)}],
            app_entries:vec![serde_json::from_value(json!({"id":"main","title":"Test","type":"proxied_web","service":"packet","port":8080})).unwrap()]
        };
        let file = dir.join(COMPOSE_FILE_NAME);
        install_suite_inner(&state, &payload, &dir).await.unwrap();
        let result = async {
            payload.version = "1.1.0".into();
            switch(
                &state,
                &Upgrade {
                    from_version: "1.0.0".into(),
                    target: payload.clone(),
                },
            )
            .await?;
            assert!(
                compose_output(&project, &file, &["ps", "-q"])
                    .await?
                    .is_empty()
            );
            set_desired_state(&state, &project, true).await?;
            apply_managed_suite(&state, &project).await?;
            run_compose_command(
                &project,
                &file,
                &[
                    "exec",
                    "-T",
                    "packet",
                    "sh",
                    "-c",
                    "echo preserved >/data/test",
                ],
            )
            .await?;
            payload.version = "1.2.0".into();
            let request = Upgrade {
                from_version: "1.1.0".into(),
                target: payload.clone(),
            };
            switch(&state, &request).await?;
            switch(&state, &request).await?;
            payload.version = "1.3.0".into();
            payload.files[0].content_base64 = STANDARD
                .encode(compose.replace("image:", "entrypoint: [/missing-program]\n    image:"));
            assert!(
                switch(
                    &state,
                    &Upgrade {
                        from_version: "1.2.0".into(),
                        target: payload
                    }
                )
                .await
                .is_err()
            );
            assert_eq!(read_suite_metadata(&project).await?.version, "1.2.0");
            let output = compose_output(
                &project,
                &file,
                &["exec", "-T", "packet", "cat", "/data/test"],
            )
            .await?;
            assert_eq!(output, b"preserved\n");
            Ok::<_, ApiError>(())
        }
        .await;
        run_compose_command(&project, &file, &["down", "-v"])
            .await
            .unwrap();
        result.unwrap();
    }
}
