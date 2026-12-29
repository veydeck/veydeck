//! 节点套件的只读快照。容器状态与用户设定的启停意图分别返回。
use super::*;
use crate::models::docker::DockerContainerState;
use veydeck_contracts::types::DockerServiceStatus;

/// 只返回排障必需的容器字段，避免把环境变量、命令及挂载凭据发给浏览器。
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Container {
    id: String,
    name: String,
    service: String,
    state: DockerContainerState,
    health: Option<String>,
}

/// 缺失服务与无健康探针分别处理，不能把未检测的服务标为健康。
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Snapshot {
    instance_id: String,
    project: String,
    expected: Vec<String>,
    containers: Vec<Container>,
}

/// 读取已登记项目并一次性查询本节点容器；不在请求内触发启动、修复或拉取。
pub(in crate::api::docker) async fn health(
    State(state): State<Arc<AppState>>,
) -> ApiResult<Response> {
    let projects = registered(&state).await?;
    // 定时健康检查可能先于前端探测发现停机，不能复用旧客户端触发 socket 激活。
    require_suite_docker(&state).await?;
    let docker = state.docker_client().await?;
    let rows = docker
        .list_containers(Some(
            query_parameters::ListContainersOptionsBuilder::new()
                .all(true)
                .build(),
        ))
        .await?;
    let mut grouped: HashMap<String, Vec<Container>> = HashMap::new();
    for row in rows {
        let Some(labels) = row.labels.as_ref() else {
            continue;
        };
        let (Some(project), Some(service)) = (
            labels.get("com.docker.compose.project"),
            labels.get("com.docker.compose.service"),
        ) else {
            continue;
        };
        if !projects.contains(project)
            || labels
                .get("com.docker.compose.oneoff")
                .is_some_and(|v| v.eq_ignore_ascii_case("true"))
        {
            continue;
        }
        let Some(item) = super::super::containers::summary_from_container(&row) else {
            continue;
        };
        let health = item.health.map(|h| h.status).or_else(|| {
            // 旧版 Docker Engine 的列表响应只在 Status 文本中提供探针状态。
            ["unhealthy", "healthy", "health: starting"]
                .into_iter()
                .find(|s| item.status_text.contains(&format!("({s})")))
                .map(|s| s.trim_start_matches("health: ").to_owned())
        });
        grouped.entry(project.clone()).or_default().push(Container {
            id: item.id,
            name: item.name,
            service: service.clone(),
            state: item.state,
            health,
        });
    }
    let mut result = Vec::new();
    for project in projects {
        let Ok(meta) = read_suite_metadata(&project).await else {
            continue;
        };
        let Ok(raw) = tokio::fs::read(suite_project_dir(&project).join(COMPOSE_FILE_NAME)).await
        else {
            continue;
        };
        let Ok(config) = serde_yaml::from_slice::<Value>(&raw) else {
            continue;
        };
        let Some(services) = config["services"].as_object() else {
            continue;
        };
        let expected = services
            .iter()
            .filter(|(_, v)| {
                v.get("profiles").is_none() && v["deploy"]["replicas"] != 0 && v["scale"] != 0
            })
            .map(|(key, _)| key.clone())
            .collect();
        let mut containers = grouped.remove(&project).unwrap_or_default();
        containers.sort_by(|a, b| a.name.cmp(&b.name));
        result.push(Snapshot {
            instance_id: meta.instance_id,
            project,
            expected,
            containers,
        });
    }
    Ok(ApiResponse::success_with_raw("Suite health", result).into_response())
}

/// 以节点的 Compose 登记表判定项目归属，停用的项目仍有登记。
async fn registered(state: &AppState) -> ApiResult<BTreeSet<String>> {
    Ok(sqlx::query_scalar::<_, String>(
        "SELECT name FROM docker_compose_projects WHERE management_kind='suite'",
    )
    .fetch_all(&state.metadata_db)
    .await?
    .into_iter()
    .collect())
}

/// 仅在用户请求统计时扫描，客户端不能指定文件系统路径。
#[derive(Deserialize)]
pub(in crate::api::docker) struct StorageQuery {
    #[serde(default)]
    measure: bool,
}

/// 只读展示卷和平台业务目录，无法测量时保留未知状态。
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct StorageItem {
    project: String,
    volume: Option<String>,
    path: PathBuf,
    retained: bool,
    bytes: Option<u64>,
}

/// 卷清单的完整性和引擎可用性分开表达，宿主机目录无需依赖 Docker。
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct StorageSnapshot {
    items: Vec<StorageItem>,
    docker_status: DockerServiceStatus,
    partial: bool,
}

/// 采用文件系统实际分配空间，不跨挂载点，不跟随目录中的链接。
async fn disk_usage(path: &FsPath) -> Option<u64> {
    if !path.is_absolute() || !tokio::fs::symlink_metadata(path).await.ok()?.is_dir() {
        return None;
    }
    let result = Command::new("du")
        .args(["-sx", "-B1", "--"])
        .arg(path)
        .kill_on_drop(true)
        .output()
        .await
        .ok()?;
    if !result.status.success() {
        return None;
    }
    String::from_utf8_lossy(&result.stdout)
        .split_whitespace()
        .next()?
        .parse()
        .ok()
}

/// 平台卷要求明确的标签和 Compose 归属；目录还需匹配当前实例，禁止猜测目录。
pub(in crate::api::docker) async fn storage(
    State(state): State<Arc<AppState>>,
    Query(query): Query<StorageQuery>,
) -> ApiResult<Response> {
    let projects = registered(&state).await?;
    let mut items = Vec::new();
    for (project, id, path) in crate::api::suite_services::owned_directories().await? {
        let retained = !projects.contains(&project);
        if !retained
            && !read_suite_metadata(&project)
                .await
                .is_ok_and(|m| m.instance_id == id)
        {
            continue;
        }
        items.push(StorageItem {
            project,
            volume: None,
            path,
            retained,
            bytes: None,
        });
    }
    let docker_status = state.docker_status().await;
    let snapshot = storage_snapshot(&state, &projects, items, docker_status, query.measure).await;
    Ok(ApiResponse::success_with_raw("Suite storage", snapshot).into_response())
}

/// 在已验证的业务目录上补充可用的卷及容量，只在引擎正常却未完整读取卷时标记 partial。
async fn storage_snapshot(
    state: &AppState,
    projects: &BTreeSet<String>,
    mut items: Vec<StorageItem>,
    mut docker_status: DockerServiceStatus,
    measure: bool,
) -> StorageSnapshot {
    let mut partial = false;
    if docker_status == DockerServiceStatus::Available {
        let volumes = async {
            let docker = state.docker_client().await?;
            Ok::<_, ApiError>(
                docker
                    .list_volumes(Some(query_parameters::ListVolumesOptions::default()))
                    .await?,
            )
        }
        .await;
        let response = match volumes {
            Ok(response) => {
                partial = response.warnings.as_ref().is_some_and(|w| !w.is_empty());
                response
            }
            Err(_) => {
                docker_status = state.docker_status().await;
                partial = docker_status == DockerServiceStatus::Available;
                Default::default()
            }
        };
        for volume in response.volumes.unwrap_or_default() {
            let Some(project) = volume.labels.get("com.docker.compose.project") else {
                continue;
            };
            let retained = !projects.contains(project);
            if retained
                && !volume
                    .labels
                    .get("veydeck.owner")
                    .is_some_and(|v| v == "suite")
            {
                continue;
            }
            if !volume.labels.contains_key("com.docker.compose.volume")
                || validate_project_name(project).is_err()
            {
                continue;
            }
            items.push(StorageItem {
                project: project.clone(),
                volume: Some(volume.name),
                path: PathBuf::from(volume.mountpoint),
                retained,
                bytes: None,
            });
        }
    }
    items.sort_by(|a, b| (&a.project, &a.volume).cmp(&(&b.project, &b.volume)));
    if measure {
        // 整次请求共享时间预算，超时只影响未完成的容量统计。
        let _ = timeout(Duration::from_secs(8), async {
            let sizes = if items.iter().any(|item| item.volume.is_some())
                && let Ok(docker) = state.docker_client().await
            {
                super::super::system::volume_sizes(&docker)
                    .await
                    .unwrap_or_default()
            } else {
                HashMap::new()
            };
            for item in &mut items {
                item.bytes = match &item.volume {
                    Some(name) => sizes.get(name).copied(),
                    None => disk_usage(&item.path).await,
                }
            }
        })
        .await;
    }
    StorageSnapshot {
        items,
        docker_status,
        partial,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 引擎不可用时不尝试读卷，仍能统计已确认归属的业务目录。
    #[tokio::test]
    async fn unavailable_engine_preserves_directory_measurement() {
        let state = crate::test_support::setup_test_state().await;
        let dir = tempfile::tempdir().unwrap();
        tokio::fs::write(dir.path().join("example"), b"data")
            .await
            .unwrap();
        for status in [
            DockerServiceStatus::NotInstalled,
            DockerServiceStatus::NotRunning,
            DockerServiceStatus::Masked,
            DockerServiceStatus::PermissionDenied,
            DockerServiceStatus::Unknown,
        ] {
            let directory = StorageItem {
                project: "example".into(),
                path: dir.path().to_owned(),
                retained: true,
                volume: None,
                bytes: None,
            };
            let snapshot = storage_snapshot(
                &state,
                &BTreeSet::new(),
                vec![directory],
                status.clone(),
                true,
            )
            .await;
            assert_eq!(snapshot.docker_status, status);
            assert!(!snapshot.partial);
            assert_eq!(snapshot.items.len(), 1);
            assert!(snapshot.items[0].bytes.is_some());
            assert_eq!(
                *state.docker_status.read().await,
                DockerServiceStatus::NotInstalled
            );
        }
    }

    /// 启动独立测试项目，通过真实 Agent 鉴权路由核对健康、容量和卸载保留状态。
    #[tokio::test]
    #[ignore = "requires isolated VEYDECK_DEV_HOME and Docker with the HTTP test image"]
    async fn docker_suite_diagnostics() {
        let home = PathBuf::from(std::env::var("VEYDECK_DEV_HOME").unwrap());
        assert!(
            home.starts_with(std::env::temp_dir()) && config::suite_root_dir().starts_with(&home)
        );
        let state = Arc::new(crate::test_support::setup_test_state().await);
        let token = Uuid::new_v4().to_string();
        let hash = hex::encode(ring::digest::digest(
            &ring::digest::SHA256,
            token.as_bytes(),
        ));
        crate::services::settings::set_string(
            &state.metadata_db,
            "runtime.command_credential_hash",
            &hash,
        )
        .await
        .unwrap();
        let app = crate::routes::state_api_router(Arc::clone(&state));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/docker/suites", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        assert!(
            !client
                .get(format!("{url}/health"))
                .send()
                .await
                .unwrap()
                .status()
                .is_success()
        );
        let project = format!("veydeck-diag-{}", Uuid::new_v4().simple());
        let dir = suite_project_dir(&project);
        let compose = "services:\n  demo:\n    image: veydeck/http-test:0.1.0-alpha.1\n    entrypoint: [sh, -c, 'sleep 180']\n    volumes: [data:/data]\nvolumes:\n  data:\n    labels:\n      veydeck.owner: suite\n";
        let payload = SuiteInstallRequest {
            adopt_retained_data: false,
            resources: None,
            instance_id: Uuid::new_v4().to_string(),
            suite_id: "veydeck.diag".into(),
            version: "1.0.0".into(),
            compose_project_name: project.clone(),
            compose_file: COMPOSE_FILE_NAME.into(),
            runtime_images: vec![],
            agent_access: None,
            files: vec![SuitePackageFile {
                path: COMPOSE_FILE_NAME.into(),
                content_base64: STANDARD.encode(compose),
            }],
            app_entries: vec![],
        };
        install_suite_inner(&state, &payload, &dir).await.unwrap();
        let file = dir.join(COMPOSE_FILE_NAME);
        let get = |path: &str| client.get(format!("{url}/{path}")).bearer_auth(&token);
        let result = async {
            run_compose_command(&project, &file, &["up", "-d", "--pull", "never"]).await?;
            let health = get("health")
                .send()
                .await
                .unwrap()
                .json::<Value>()
                .await
                .unwrap();
            let active = get("storage?measure=true")
                .send()
                .await
                .unwrap()
                .json::<Value>()
                .await
                .unwrap();
            run_compose_command(&project, &file, &["down"]).await?;
            sqlx::query("DELETE FROM docker_compose_projects WHERE name=?")
                .bind(&project)
                .execute(&state.metadata_db)
                .await?;
            let retained = get("storage")
                .send()
                .await
                .unwrap()
                .json::<Value>()
                .await
                .unwrap();
            Ok::<_, ApiError>((health, active, retained))
        }
        .await;
        run_compose_command(&project, &file, &["down", "-v"])
            .await
            .unwrap();
        server.abort();
        let (health, active, retained) = result.unwrap();
        assert_eq!(health["data"][0]["instanceId"], payload.instance_id);
        assert_eq!(health["data"][0]["containers"][0]["state"], "running");
        assert_eq!(health["data"][0]["expected"], json!(["demo"]));
        for (result, removed) in [(active, false), (retained, true)] {
            let item = result["data"]["items"]
                .as_array()
                .unwrap()
                .iter()
                .find(|item| item["project"] == project)
                .unwrap();
            assert_eq!(item["retained"], removed);
            assert_eq!(item["bytes"].is_null(), removed);
        }
    }
}
