//! Docker 镜像 API：镜像列表与管理操作。

use crate::api::docker::context::DockerOperationContext;
use crate::api::docker::daemon_settings;
use crate::models::docker;
use crate::state::AppState;
use crate::types::{AgentError, ApiError, ApiResponse, ApiResult};

use axum::{
    Json,
    body::Body,
    extract::{Multipart, Path, Query, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
};

use bollard::Docker;
use bollard::models::{ContainerSummary, ImageSummary};
use bollard::query_parameters;
use bollard::query_parameters::{CreateImageOptions, ImportImageOptions};
use futures_util::{StreamExt, TryStreamExt};
use serde::{Deserialize, Serialize};
use serde_json::json;
use veydeck_contracts::api::ErrorCode;

use std::collections::HashMap;
use std::default::Default;
use std::path::PathBuf;
use std::sync::{
    Arc, LazyLock, Mutex,
    atomic::{AtomicBool, Ordering},
};
use std::time::Duration;
use tokio::fs::{File, OpenOptions};
use tokio::io::AsyncWriteExt;
use tokio_util::codec::{BytesCodec, FramedRead};
use tracing::info;
use uuid::Uuid;

static IMAGE_PULL_TASKS: LazyLock<Mutex<HashMap<String, ImagePullTask>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

const DOCKER_HUB_TAGS_URL: &str = "https://hub.docker.com/v2/repositories";
const DOCKER_HUB_SEARCH_URL: &str = "https://hub.docker.com/v2/search/repositories/";
const DOCKER_HUB_TAG_PAGE_SIZE: u32 = 100;
const DEFAULT_PAGE_SIZE: u32 = 10;
const MAX_PAGE_SIZE: u32 = 100;
const MAX_IMAGE_ARCHIVE_BYTES: u64 = 10_000_000_000;
const MAX_PUBLIC_IMAGE_IMPORT_ERROR_CHARS: usize = 1024;
const IMAGE_UNPACK_ERROR_PREFIX: &str = "Error unpacking image ";
const IMAGE_ARCHIVE_SUFFIXES: [&str; 10] = [
    ".tar", ".tar.gz", ".tgz", ".tar.bz2", ".tbz", ".tbz2", ".tar.xz", ".txz", ".tar.zst", ".tzst",
];

/// 上传期间持有临时文件路径，确保正常结束或任务取消时都能清理。
struct TemporaryImageUpload {
    path: PathBuf,
    writer: Option<File>,
}

impl TemporaryImageUpload {
    async fn create() -> Result<Self, AgentError> {
        let path = std::env::temp_dir().join(format!("docker-image-{}.archive", Uuid::new_v4()));
        let writer = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
            .await
            .map_err(AgentError::FileOperation)?;
        Ok(Self {
            path,
            writer: Some(writer),
        })
    }

    fn writer_mut(&mut self) -> Result<&mut File, AgentError> {
        self.writer
            .as_mut()
            .ok_or_else(|| AgentError::Internal("image upload writer is closed".to_string()))
    }

    async fn finish_writing(&mut self) -> Result<(), AgentError> {
        let mut writer = self
            .writer
            .take()
            .ok_or_else(|| AgentError::Internal("image upload writer is closed".to_string()))?;
        writer.flush().await.map_err(AgentError::FileOperation)?;
        drop(writer);
        Ok(())
    }

    async fn open_reader(&self) -> Result<File, AgentError> {
        File::open(&self.path)
            .await
            .map_err(AgentError::FileOperation)
    }
}

impl Drop for TemporaryImageUpload {
    fn drop(&mut self) {
        self.writer.take();
        if let Err(error) = std::fs::remove_file(&self.path)
            && error.kind() != std::io::ErrorKind::NotFound
        {
            tracing::error!(
                path = %self.path.display(),
                %error,
                "Failed to remove Docker image upload temporary file"
            );
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PullRequest {
    pub image_name: String,
    pub tag: Option<String>,
}

/// 批量检查镜像是否存在的请求。
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImageAvailabilityRequest {
    pub images: Vec<String>,
}

/// 单个镜像在当前节点的可用状态。
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ImageAvailability {
    pub image_ref: String,
    pub available: bool,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResolveRequest {
    pub image_name: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImageSearchRequest {
    pub keyword: String,
    pub page: Option<u32>,
    pub page_size: Option<u32>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImageTagsRequest {
    pub repository: String,
    pub page: Option<u32>,
    pub page_size: Option<u32>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ImageSearchResponse {
    pub page: u32,
    pub page_size: u32,
    pub has_more: bool,
    pub results: Vec<ImageSearchResult>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ImageSearchResult {
    pub repository: String,
    pub display_name: String,
    pub description: Option<String>,
    pub star_count: Option<i64>,
    pub pull_count: Option<i64>,
    pub is_official: bool,
    pub is_automated: bool,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ImageTagsResponse {
    pub repository: String,
    pub page: u32,
    pub page_size: u32,
    pub has_more: bool,
    pub tags: Vec<ImageTagInfo>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ImageResolveResponse {
    pub repository: String,
    pub display_name: String,
    pub requested_tag: Option<String>,
    pub default_tag: Option<String>,
    pub tags: Vec<ImageTagInfo>,
}

#[derive(Debug, Serialize, Deserialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct ImageTagInfo {
    pub name: String,
    pub full_size: Option<i64>,
    pub last_updated: Option<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ImagePullStartResponse {
    pub task_id: String,
}

#[derive(Debug, Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct ImagePullProgressResponse {
    pub task_id: String,
    pub image_name: String,
    pub image_ref: String,
    pub tag: Option<String>,
    pub status: ImagePullStatus,
    pub progress_percent: u8,
    pub status_text: Option<String>,
    pub error: Option<String>,
    pub layers: Vec<ImagePullLayerProgress>,
}

#[derive(Debug, Serialize, Clone, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum ImagePullStatus {
    Pending,
    Pulling,
    Success,
    Failed,
    Cancelled,
}

#[derive(Debug, Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct ImagePullLayerProgress {
    pub id: String,
    pub status: Option<String>,
    pub progress_percent: Option<u8>,
}

#[derive(Debug, Clone)]
struct ImagePullTask {
    target: RegistryPullTarget,
    status: ImagePullStatus,
    progress_percent: u8,
    status_text: Option<String>,
    error: Option<String>,
    layers: HashMap<String, ImagePullLayerProgress>,
    cancel: Arc<AtomicBool>,
}

/// 精确检查请求中的镜像引用是否存在于当前 Docker 守护进程。
pub async fn image_availability(
    State(state): State<Arc<AppState>>,
    Json(payload): Json<ImageAvailabilityRequest>,
) -> ApiResult<Response> {
    if payload.images.is_empty() {
        return Err(AgentError::BadRequest("images must not be empty".to_string()).into());
    }
    let docker = state.docker_client().await?;
    let mut result = Vec::with_capacity(payload.images.len());
    for image in payload.images {
        let image_ref = image.trim().to_string();
        if image_ref.is_empty() {
            return Err(
                AgentError::BadRequest("image reference must not be empty".to_string()).into(),
            );
        }
        result.push(ImageAvailability {
            available: docker
                .inspect_image(
                    &image_ref,
                    None::<bollard::query_parameters::InspectImageOptions>,
                )
                .await
                .is_ok(),
            image_ref,
        });
    }
    Ok(ApiResponse::success_with_raw("Image availability loaded", Some(result)).into_response())
}

#[derive(Debug, Deserialize)]
struct DockerHubTagsResponse {
    count: Option<i64>,
    next: Option<String>,
    results: Vec<DockerHubTag>,
}

#[derive(Debug, Deserialize)]
struct DockerHubTag {
    name: String,
    full_size: Option<i64>,
    last_updated: Option<String>,
}

#[derive(Debug, Deserialize)]
struct DockerHubSearchResponse {
    count: Option<i64>,
    next: Option<String>,
    results: Vec<DockerHubSearchItem>,
}

#[derive(Debug, Deserialize)]
struct DockerHubSearchItem {
    repo_name: String,
    short_description: Option<String>,
    star_count: Option<i64>,
    pull_count: Option<i64>,
    is_official: Option<bool>,
    is_automated: Option<bool>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportQuery {
    pub image_name: String,
}

/// 获取本地所有 Docker 镜像的摘要信息列表。
///
/// 此函数通过调用 `bollard` 的 `list_images` 方法与 Docker 守护进程通信，
/// 并将获取到的镜像列表作为 `ApiResponse` 返回。
pub async fn list_images(State(state): State<Arc<AppState>>) -> ApiResult<Response> {
    info!("Requesting docker images");
    let docker = state.docker_client().await?;
    let mut images: Vec<ImageSummary> = docker
        .list_images(Some(query_parameters::ListImagesOptions::default()))
        .await?;
    veydeck_api::docker_images::fill_missing_image_container_counts(&docker, &mut images).await?;
    let images = normalized_image_list(images);
    Ok(ApiResponse::success_with_raw("Image list loaded", Some(images)).into_response())
}

/// 将 Docker 原始镜像摘要转换为稳定排序的领域列表。
fn normalized_image_list(images: Vec<ImageSummary>) -> Vec<docker::DockerImageSummary> {
    let mut images = images
        .into_iter()
        .map(|image| {
            let dangling = image.repo_tags.is_empty()
                || image.repo_tags.iter().all(|tag| tag == "<none>:<none>");
            docker::DockerImageSummary {
                id: image.id,
                tags: image.repo_tags,
                digests: image.repo_digests,
                created_at: image.created,
                size_bytes: image.size,
                container_count: image.containers,
                dangling,
            }
        })
        .collect::<Vec<_>>();
    images.sort_by(|left, right| {
        image_sort_key(left)
            .cmp(&image_sort_key(right))
            .then_with(|| left.id.cmp(&right.id))
    });
    images
}

/// 返回镜像稳定排序使用的首个有效标签。
fn image_sort_key(image: &docker::DockerImageSummary) -> String {
    image
        .tags
        .iter()
        .find(|tag| tag.as_str() != "<none>:<none>")
        .map(|tag| tag.to_lowercase())
        .unwrap_or_else(|| image.id.to_lowercase())
}

/// 根据镜像 ID 或名称删除一个本地 Docker 镜像。
///
/// # 参数
/// - `state`: 共享的应用状态。
/// - `id`: 待删除镜像的内容寻址 ID。
///
/// # 处理流程
/// 1. 调用 `bollard` 的 `remove_image` 方法执行删除操作。
/// 2. 记录删除成功或失败的 Docker 操作日志。
/// 3. 将 Docker API 的返回结果封装在 `ApiResponse` 中返回给客户端。
pub async fn remove_image(
    State(state): State<Arc<AppState>>,
    context: DockerOperationContext,
    Path(id): Path<String>,
) -> ApiResult<Response> {
    info!(image_id = %id, "Requesting Docker image removal");
    let mut image_name = id.clone();
    let result: ApiResult<Response> = async {
        let docker = state.docker_client().await?;
        let image = docker
            .inspect_image(&id, None::<bollard::query_parameters::InspectImageOptions>)
            .await?;
        image_name = image
            .repo_tags
            .as_ref()
            .and_then(|tags| tags.first())
            .cloned()
            .unwrap_or_else(|| id.clone());
        let references = list_image_references(&docker, &id).await?;
        ensure_image_unused(&references)?;
        let images = docker
            .remove_image(
                &id,
                Some(query_parameters::RemoveImageOptions::default()),
                None,
            )
            .await?;
        Ok(ApiResponse::success_with_raw("Image removed", Some(images)).into_response())
    }
    .await;
    context
        .finish(
            &state.metadata_db,
            "docker_image_remove",
            Some(("image", &id)),
            json!({ "name": image_name }),
            true,
            result,
        )
        .await
}

/// 查询所有引用指定镜像的容器。
async fn list_image_references(docker: &Docker, image_id: &str) -> ApiResult<Vec<String>> {
    let filters = HashMap::from([("ancestor".to_string(), vec![image_id.to_string()])]);
    let options = query_parameters::ListContainersOptionsBuilder::new()
        .all(true)
        .filters(&filters)
        .build();
    let containers = docker.list_containers(Some(options)).await?;
    Ok(image_reference_names(&containers))
}

/// 从容器摘要提取稳定排序且可安全展示的名称。
fn image_reference_names(containers: &[ContainerSummary]) -> Vec<String> {
    let mut names = containers
        .iter()
        .map(|container| {
            container
                .names
                .as_ref()
                .and_then(|names| names.first())
                .map(|name| name.trim_start_matches('/').to_string())
                .filter(|name| !name.is_empty())
                .or_else(|| {
                    container
                        .id
                        .as_ref()
                        .map(|id| id.chars().take(12).collect())
                })
                .unwrap_or_else(|| "unknown".to_string())
        })
        .collect::<Vec<_>>();
    names.sort_by_key(|name| name.to_lowercase());
    names
}

/// 拒绝删除仍被容器引用的镜像。
fn ensure_image_unused(references: &[String]) -> ApiResult<()> {
    if references.is_empty() {
        return Ok(());
    }
    let names = references
        .iter()
        .take(5)
        .map(String::as_str)
        .collect::<Vec<_>>()
        .join(", ");
    Err(ApiError::conflict(
        ErrorCode::DockerImageInUse,
        format!(
            "image is referenced by {} container(s): {names}",
            references.len()
        ),
    )
    .with_detail(names))
}

/// 搜索 Docker Hub 镜像仓库。
pub async fn search_images(Json(payload): Json<ImageSearchRequest>) -> ApiResult<Response> {
    let keyword = payload.keyword.trim();
    if keyword.is_empty() {
        return Err(AgentError::BadRequest("keyword must not be empty".to_string()).into());
    }

    let page = payload.page.unwrap_or(1).max(1);
    let page_size = clamp_page_size(payload.page_size);
    let response = docker_hub_client()
        .await?
        .get(DOCKER_HUB_SEARCH_URL)
        .query(&[
            ("query", keyword.to_string()),
            ("page", page.to_string()),
            ("page_size", page_size.to_string()),
        ])
        .send()
        .await
        .map_err(|err| docker_hub_request_error("search Docker Hub images", &err))?;

    if !response.status().is_success() {
        let status = response.status();
        let body = response.text().await.unwrap_or_default();
        return Err(AgentError::DockerOperation(format!(
            "Docker Hub image search failed with status {status}: {body}"
        ))
        .into());
    }

    let result = response
        .json::<DockerHubSearchResponse>()
        .await
        .map_err(|err| {
            AgentError::DockerOperation(format!("failed to parse image search response: {err}"))
        })?;
    let results = result
        .results
        .into_iter()
        .map(|item| {
            let is_official = item.is_official.unwrap_or(false);
            let repository = normalize_search_repository(&item.repo_name, is_official);
            ImageSearchResult {
                repository,
                display_name: item.repo_name,
                description: item.short_description,
                star_count: item.star_count,
                pull_count: item.pull_count,
                is_official,
                is_automated: item.is_automated.unwrap_or(false),
            }
        })
        .collect::<Vec<_>>();

    Ok(ApiResponse::success_with_raw(
        "Image search loaded",
        Some(ImageSearchResponse {
            page,
            page_size,
            has_more: has_more_page(result.next, result.count, page, page_size),
            results,
        }),
    )
    .into_response())
}

/// 分页加载 Docker Hub 镜像 tag。
pub async fn image_tags(Json(payload): Json<ImageTagsRequest>) -> ApiResult<Response> {
    let image_ref = parse_docker_hub_image_ref(&payload.repository)?;
    let page = payload.page.unwrap_or(1).max(1);
    let page_size = clamp_page_size(payload.page_size);
    let response = fetch_docker_hub_tags(&image_ref, page, page_size).await?;
    let has_more = has_more_page(response.next.clone(), response.count, page, page_size);
    let tags = response
        .results
        .into_iter()
        .map(|tag| ImageTagInfo {
            name: tag.name,
            full_size: tag.full_size,
            last_updated: tag.last_updated,
        })
        .collect::<Vec<_>>();

    Ok(ApiResponse::success_with_raw(
        "Image tags loaded",
        Some(ImageTagsResponse {
            repository: image_ref.repository_ref(),
            page,
            page_size,
            has_more,
            tags,
        }),
    )
    .into_response())
}

/// 解析 Docker Hub 镜像引用并加载可选 tag。
pub async fn resolve_image(Json(payload): Json<ResolveRequest>) -> ApiResult<Response> {
    let image_ref = parse_docker_hub_image_ref(&payload.image_name)?;
    let tags = fetch_docker_hub_tags(&image_ref, 1, DOCKER_HUB_TAG_PAGE_SIZE)
        .await?
        .results
        .into_iter()
        .map(|tag| ImageTagInfo {
            name: tag.name,
            full_size: tag.full_size,
            last_updated: tag.last_updated,
        })
        .collect::<Vec<_>>();

    let default_tag = image_ref
        .requested_tag
        .as_ref()
        .filter(|requested| tags.iter().any(|tag| tag.name == **requested))
        .cloned();

    Ok(ApiResponse::success_with_raw(
        "Image resolved",
        Some(ImageResolveResponse {
            repository: image_ref.repository_ref(),
            display_name: image_ref.display_name(),
            requested_tag: image_ref.requested_tag,
            default_tag,
            tags,
        }),
    )
    .into_response())
}

/// 根据当前节点的 Docker 代理设置创建查询客户端。
async fn docker_hub_client() -> ApiResult<reqwest::Client> {
    build_docker_hub_client(daemon_settings::active_proxy().await?.as_deref()).map_err(Into::into)
}

/// 显式禁用环境变量代理，使查询行为遵循 Docker 应用的代理开关。
fn build_docker_hub_client(proxy: Option<&str>) -> Result<reqwest::Client, AgentError> {
    let mut builder = reqwest::Client::builder()
        .no_proxy()
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(30));
    if let Some(address) = proxy {
        let proxy = reqwest::Proxy::all(address).map_err(|_| {
            AgentError::DockerOperation("invalid Docker Hub proxy configuration".to_string())
        })?;
        builder = builder.proxy(proxy);
    }
    builder.build().map_err(|_| {
        AgentError::DockerOperation("failed to build Docker Hub HTTP client".to_string())
    })
}

/// 仅返回安全的错误类别，避免底层连接错误携带代理凭据。
fn docker_hub_request_error(operation: &str, error: &reqwest::Error) -> AgentError {
    let reason = if error.is_timeout() {
        "request timed out"
    } else if error.is_connect() {
        "connection failed"
    } else {
        "request failed"
    };
    AgentError::DockerOperation(format!("failed to {operation}: {reason}"))
}

/// 使用当前节点代理分页查询 Docker Hub 标签。
async fn fetch_docker_hub_tags(
    image_ref: &DockerHubImageRef,
    page: u32,
    page_size: u32,
) -> ApiResult<DockerHubTagsResponse> {
    let url = format!(
        "{}/{}/{}/tags",
        DOCKER_HUB_TAGS_URL, image_ref.namespace, image_ref.repository
    );
    let response = docker_hub_client()
        .await?
        .get(url)
        .query(&[
            ("page", page.to_string()),
            ("page_size", page_size.to_string()),
        ])
        .send()
        .await
        .map_err(|err| docker_hub_request_error("query Docker Hub tags", &err))?;

    if !response.status().is_success() {
        let status = response.status();
        let body = response.text().await.unwrap_or_default();
        return Err(AgentError::DockerOperation(format!(
            "Docker Hub tag query failed with status {status}: {body}"
        ))
        .into());
    }

    response
        .json::<DockerHubTagsResponse>()
        .await
        .map_err(|err| {
            AgentError::DockerOperation(format!("failed to parse tag response: {err}")).into()
        })
}

fn clamp_page_size(page_size: Option<u32>) -> u32 {
    page_size
        .unwrap_or(DEFAULT_PAGE_SIZE)
        .clamp(1, MAX_PAGE_SIZE)
}

fn has_more_page(next: Option<String>, count: Option<i64>, page: u32, page_size: u32) -> bool {
    if next.as_deref().is_some_and(|value| !value.is_empty()) {
        return true;
    }
    count.is_some_and(|count| i64::from(page * page_size) < count)
}

fn normalize_search_repository(repo_name: &str, is_official: bool) -> String {
    if repo_name.contains('/') {
        repo_name.to_string()
    } else if is_official {
        format!("library/{repo_name}")
    } else {
        repo_name.to_string()
    }
}

/// 启动镜像拉取任务，并返回可轮询的任务 ID。
pub async fn pull_image(
    State(state): State<Arc<AppState>>,
    context: DockerOperationContext,
    Json(payload): Json<PullRequest>,
) -> ApiResult<Response> {
    let target = parse_registry_pull_target(&payload.image_name, payload.tag.as_deref())?;
    let task_id = Uuid::new_v4().to_string();
    let cancel = Arc::new(AtomicBool::new(false));

    {
        let mut tasks = IMAGE_PULL_TASKS
            .lock()
            .expect("image pull task lock poisoned");
        tasks.insert(
            task_id.clone(),
            ImagePullTask {
                target: target.clone(),
                status: ImagePullStatus::Pending,
                progress_percent: 0,
                status_text: Some("Waiting to pull image".to_string()),
                error: None,
                layers: HashMap::new(),
                cancel: Arc::clone(&cancel),
            },
        );
    }

    let task_id_for_worker = task_id.clone();
    let worker_context = context.clone();
    tokio::spawn(async move {
        run_image_pull_task(state, worker_context, task_id_for_worker, target, cancel).await;
    });

    Ok(ApiResponse::success_with_raw(
        "Image pull task started",
        Some(ImagePullStartResponse { task_id }),
    )
    .into_response())
}

/// 获取镜像拉取任务进度。
pub async fn pull_image_progress(Path(task_id): Path<String>) -> ApiResult<Response> {
    let progress = {
        let tasks = IMAGE_PULL_TASKS
            .lock()
            .expect("image pull task lock poisoned");
        let Some(task) = tasks.get(&task_id) else {
            return Err(
                AgentError::BadRequest(format!("image pull task `{task_id}` not found")).into(),
            );
        };
        task.to_response(task_id.clone())
    };

    Ok(ApiResponse::success_with_raw("Image pull progress loaded", Some(progress)).into_response())
}

/// 取消镜像拉取任务。
pub async fn cancel_pull_image(
    State(state): State<Arc<AppState>>,
    context: DockerOperationContext,
    Path(task_id): Path<String>,
) -> ApiResult<Response> {
    let (progress, image_ref) = {
        let mut tasks = IMAGE_PULL_TASKS
            .lock()
            .expect("image pull task lock poisoned");
        let Some(task) = tasks.get_mut(&task_id) else {
            return Err(
                AgentError::BadRequest(format!("image pull task `{task_id}` not found")).into(),
            );
        };
        match task.status {
            ImagePullStatus::Pending | ImagePullStatus::Pulling => {
                task.cancel.store(true, Ordering::Relaxed);
                task.status_text = Some("Canceling image pull".to_string());
            }
            ImagePullStatus::Success | ImagePullStatus::Failed | ImagePullStatus::Cancelled => {}
        }
        (
            task.to_response(task_id.clone()),
            task.target.image_ref.clone(),
        )
    };

    let response =
        ApiResponse::success_with_raw("Image pull cancellation requested", Some(progress))
            .into_response();
    if !context.is_image_acquisition() {
        context
            .record_success(
                &state.metadata_db,
                "docker_image_pull_cancel_requested",
                Some(("imagePullTask", &task_id)),
                json!({ "taskId": task_id, "imageRef": image_ref }),
                true,
            )
            .await;
    }
    Ok(response)
}

async fn run_image_pull_task(
    state: Arc<AppState>,
    context: DockerOperationContext,
    task_id: String,
    target: RegistryPullTarget,
    cancel: Arc<AtomicBool>,
) {
    let image_name = &target.repository;
    let tag = &target.tag;
    let image_ref = &target.image_ref;
    let image_acquisition = context.is_image_acquisition();
    let context = context.into_public_system_actor();
    update_pull_task(&task_id, |task| {
        task.status = ImagePullStatus::Pulling;
        task.progress_percent = 5;
        task.status_text = Some(format!("Pulling {image_ref}"));
    });

    let result = async {
        pull_registry_image(
            &state,
            image_ref,
            || cancel.load(Ordering::Relaxed),
            |info| update_pull_task_from_stream(&task_id, info),
        )
        .await
    }
    .await;

    let target = image_ref;
    let (event_code, target_kind) = image_pull_audit_descriptor(image_acquisition);
    let target_id = if image_acquisition {
        target.as_str()
    } else {
        task_id.as_str()
    };
    match result {
        Ok(()) => {
            context
                .record_success(
                    &state.metadata_db,
                    event_code,
                    Some((target_kind, target_id)),
                    json!({ "imageRef": target, "name": image_name, "tag": tag }),
                    false,
                )
                .await;
        }
        Err(_) if cancel.load(Ordering::Relaxed) => {
            context
                .record_canceled(
                    &state.metadata_db,
                    event_code,
                    Some((target_kind, target_id)),
                    json!({ "imageRef": target, "name": image_name, "tag": tag }),
                )
                .await;
        }
        Err(ref error) => {
            context
                .record_failure(
                    &state.metadata_db,
                    event_code,
                    Some((target_kind, target_id)),
                    json!({ "imageRef": target, "name": image_name, "tag": tag }),
                    error.to_string(),
                )
                .await;
        }
    }
    update_pull_task(&task_id, |task| match &result {
        Ok(()) => {
            task.status = ImagePullStatus::Success;
            task.progress_percent = 100;
            task.status_text = Some("Image pull completed".to_string());
        }
        Err(_) if cancel.load(Ordering::Relaxed) => {
            task.status = ImagePullStatus::Cancelled;
            task.progress_percent = task.progress_percent.min(99);
            task.status_text = Some("Image pull cancelled".to_string());
            task.error = None;
        }
        Err(err) => {
            task.status = ImagePullStatus::Failed;
            task.progress_percent = task.progress_percent.min(99);
            task.status_text = Some("Image pull failed".to_string());
            task.error = Some(err.to_string());
        }
    });
}

/// 通过 Docker Registry 拉取镜像，并把原始进度事件交给调用方。
pub async fn pull_registry_image(
    state: &Arc<AppState>,
    image_ref: &str,
    is_cancelled: impl Fn() -> bool,
    mut on_progress: impl FnMut(bollard::models::CreateImageInfo),
) -> Result<(), AgentError> {
    let docker = state
        .docker_client()
        .await
        .map_err(|err| AgentError::DockerOperation(err.to_string()))?;
    let (from_image, tag) = split_registry_image_ref(image_ref);
    let options = CreateImageOptions {
        from_image: Some(from_image),
        tag,
        ..Default::default()
    };
    let mut stream = docker.create_image(Some(options), None, None);
    while let Some(message) = stream.next().await {
        if is_cancelled() {
            return Err(AgentError::DockerOperation(
                "image pull cancelled".to_string(),
            ));
        }
        let info = message.map_err(|err| AgentError::DockerOperation(err.to_string()))?;
        if let Some(error) = info
            .error_detail
            .as_ref()
            .and_then(|detail| detail.message.clone())
        {
            return Err(AgentError::DockerOperation(error));
        }
        on_progress(info);
        tokio::task::yield_now().await;
    }
    Ok(())
}

fn split_registry_image_ref(image_ref: &str) -> (String, Option<String>) {
    if let Some((name, digest)) = image_ref.split_once('@') {
        let (repository, _) = split_registry_image_ref(name);
        return (repository, Some(digest.to_string()));
    }
    let slash = image_ref.rfind('/').unwrap_or(0);
    if let Some(colon) = image_ref.rfind(':').filter(|colon| *colon > slash) {
        (
            image_ref[..colon].to_string(),
            Some(image_ref[colon + 1..].to_string()),
        )
    } else {
        (image_ref.to_string(), Some("latest".to_string()))
    }
}

fn update_pull_task_from_stream(task_id: &str, info: bollard::models::CreateImageInfo) {
    update_pull_task(task_id, |task| {
        if let Some(status) = info.status.clone() {
            task.status_text = Some(match &info.id {
                Some(id) => format!("{id}: {status}"),
                None => status.clone(),
            });
        }

        let layer_id = info.id.unwrap_or_else(|| "image".to_string());
        if let Some(status) = info.status {
            let progress_percent = info.progress_detail.and_then(|detail| {
                let (Some(current), Some(total)) = (detail.current, detail.total) else {
                    return None;
                };
                if total <= 0 {
                    return None;
                }
                Some(
                    ((current as f64 / total as f64) * 100.0)
                        .round()
                        .clamp(0.0, 100.0) as u8,
                )
            });

            task.layers.insert(
                layer_id.clone(),
                ImagePullLayerProgress {
                    id: layer_id,
                    status: Some(status),
                    progress_percent,
                },
            );
        }

        let layer_progress = task
            .layers
            .values()
            .filter_map(|layer| layer.progress_percent.map(u32::from))
            .collect::<Vec<_>>();
        if layer_progress.is_empty() {
            task.progress_percent = task.progress_percent.clamp(10, 95);
        } else {
            let average = layer_progress.iter().sum::<u32>()
                / u32::try_from(layer_progress.len()).unwrap_or(1);
            task.progress_percent = (average as u8).clamp(5, 95);
        }
    });
}

fn update_pull_task(task_id: &str, update: impl FnOnce(&mut ImagePullTask)) {
    let mut tasks = IMAGE_PULL_TASKS
        .lock()
        .expect("image pull task lock poisoned");
    if let Some(task) = tasks.get_mut(task_id) {
        update(task);
    }
}

impl ImagePullTask {
    fn to_response(&self, task_id: String) -> ImagePullProgressResponse {
        let mut layers = self.layers.values().cloned().collect::<Vec<_>>();
        layers.sort_by(|left, right| left.id.cmp(&right.id));
        ImagePullProgressResponse {
            task_id,
            image_name: self.target.repository.clone(),
            image_ref: self.target.image_ref.clone(),
            tag: self.target.tag.clone(),
            status: self.status.clone(),
            progress_percent: self.progress_percent,
            status_text: self.status_text.clone(),
            error: self.error.clone(),
            layers,
        }
    }
}

/// 镜像拉取目标独立于标签浏览，完整引用贯穿任务、进度和审计。
#[derive(Debug, Clone, PartialEq, Eq)]
struct RegistryPullTarget {
    repository: String,
    tag: Option<String>,
    image_ref: String,
}

/// 解析拉取引用；摘要优先，拒绝通过单独 tag 参数覆盖摘要。
fn parse_registry_pull_target(
    raw: &str,
    tag_override: Option<&str>,
) -> Result<RegistryPullTarget, AgentError> {
    let raw = raw.trim();
    if raw.chars().any(char::is_whitespace) || raw.contains("://") {
        return Err(AgentError::BadRequest("invalid image reference".into()));
    }
    let tag_override = tag_override.map(str::trim).filter(|tag| !tag.is_empty());
    let (name, digest) = match raw.split_once('@') {
        Some((name, digest)) => {
            let hash = digest.strip_prefix("sha256:").ok_or_else(|| {
                AgentError::BadRequest("only sha256 image digests are supported".into())
            })?;
            if hash.len() != 64 || !hash.bytes().all(|value| value.is_ascii_hexdigit()) {
                return Err(AgentError::BadRequest(
                    "sha256 image digest must contain 64 hexadecimal characters".into(),
                ));
            }
            if tag_override.is_some() {
                return Err(AgentError::BadRequest(
                    "tag must not be supplied separately for a digest image reference".into(),
                ));
            }
            (name, Some(digest))
        }
        None => (raw, None),
    };
    let parsed = parse_docker_hub_image_ref(name)?;
    let repository = parsed.repository_ref();
    let tag = if digest.is_some() {
        parsed.requested_tag
    } else {
        Some(
            tag_override
                .map(str::to_string)
                .or(parsed.requested_tag)
                .unwrap_or_else(|| "latest".into()),
        )
    };
    if tag.as_ref().is_some_and(|value| {
        value.len() > 128
            || !value.bytes().enumerate().all(|(index, ch)| {
                ch.is_ascii_alphanumeric() || ch == b'_' || (index > 0 && matches!(ch, b'.' | b'-'))
            })
    }) {
        return Err(AgentError::BadRequest("invalid image tag".into()));
    }
    let mut image_ref = repository.clone();
    if let Some(tag) = &tag {
        image_ref.push(':');
        image_ref.push_str(tag);
    }
    if let Some(digest) = digest {
        image_ref.push('@');
        image_ref.push_str(&digest.to_ascii_lowercase());
    }
    Ok(RegistryPullTarget {
        repository,
        tag,
        image_ref,
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct DockerHubImageRef {
    namespace: String,
    repository: String,
    requested_tag: Option<String>,
}

impl DockerHubImageRef {
    fn repository_ref(&self) -> String {
        format!("{}/{}", self.namespace, self.repository)
    }

    fn display_name(&self) -> String {
        if self.namespace == "library" {
            self.repository.clone()
        } else {
            self.repository_ref()
        }
    }
}

fn parse_docker_hub_image_ref(raw: &str) -> Result<DockerHubImageRef, AgentError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(AgentError::BadRequest(
            "imageName must not be empty".to_string(),
        ));
    }
    if trimmed.contains('@') {
        return Err(AgentError::BadRequest(
            "image digest references are not supported by image registry parsing".to_string(),
        ));
    }

    let (without_tag, requested_tag) = split_reference_tag(trimmed)?;
    let path = without_tag
        .strip_prefix("docker.io/")
        .unwrap_or(without_tag);
    let parts = path.split('/').collect::<Vec<_>>();
    if parts.iter().any(|part| part.trim().is_empty()) {
        return Err(AgentError::BadRequest(
            "imageName contains an empty path segment".to_string(),
        ));
    }

    let (namespace, repository) = match parts.as_slice() {
        [repository] => ("library".to_string(), (*repository).to_string()),
        [namespace, repository] => ((*namespace).to_string(), (*repository).to_string()),
        [registry, ..]
            if registry.contains('.') || registry.contains(':') || *registry == "localhost" =>
        {
            return Err(AgentError::BadRequest(
                "only Docker Hub image references are supported in image registry".to_string(),
            ));
        }
        _ => {
            return Err(AgentError::BadRequest(
                "Docker Hub image references must be image or namespace/image".to_string(),
            ));
        }
    };

    Ok(DockerHubImageRef {
        namespace,
        repository,
        requested_tag,
    })
}

fn split_reference_tag(reference: &str) -> Result<(&str, Option<String>), AgentError> {
    let slash_index = reference.rfind('/').map_or(0, |index| index + 1);
    let Some(relative_colon_index) = reference[slash_index..].rfind(':') else {
        return Ok((reference, None));
    };
    let colon_index = slash_index + relative_colon_index;
    let name = &reference[..colon_index];
    let tag = reference[colon_index + 1..].trim();
    if tag.is_empty() {
        return Err(AgentError::BadRequest(
            "image tag must not be empty".to_string(),
        ));
    }
    Ok((name, Some(tag.to_string())))
}

/// 将当前节点 Docker 镜像导出为 tar 流。
pub async fn export_image(
    State(state): State<Arc<AppState>>,
    context: DockerOperationContext,
    Query(query): Query<ExportQuery>,
) -> ApiResult<Response> {
    let image_name = query.image_name.trim();
    if image_name.is_empty() {
        return Err(AgentError::BadRequest("imageName must not be empty".to_string()).into());
    }

    let result: ApiResult<Response> = async {
        let docker = state.docker_client().await?;
        docker
            .inspect_image(
                image_name,
                None::<bollard::query_parameters::InspectImageOptions>,
            )
            .await?;
        let stream = docker
            .export_image(
                image_name,
                None::<bollard::query_parameters::ExportImageOptions>,
            )
            .map(|chunk| chunk.map_err(std::io::Error::other));
        let body = Body::from_stream(stream);

        Ok(Response::builder()
            .header(header::CONTENT_TYPE, "application/x-tar")
            .header(
                header::CONTENT_DISPOSITION,
                "attachment; filename=\"image.tar\"",
            )
            .body(body)?)
    }
    .await;
    context
        .finish(
            &state.metadata_db,
            "docker_image_export_requested",
            Some(("image", image_name)),
            json!({ "imageRef": image_name }),
            false,
            result,
        )
        .await
}

/// 接收流式上传的 Docker 镜像归档，并导入到本地 Docker 中。
pub async fn load_image(
    State(state): State<Arc<AppState>>,
    context: DockerOperationContext,
    headers: HeaderMap,
    multipart: Multipart,
) -> ApiResult<Response> {
    let image_acquisition = context.is_image_acquisition();
    let image_ref = image_acquisition
        .then(|| {
            headers
                .get("x-veydeck-image-ref")
                .and_then(|value| value.to_str().ok())
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(|value| value.chars().take(512).collect::<String>())
        })
        .and_then(|value| value);
    let context = context.into_public_system_actor();
    let result = load_image_inner(Arc::clone(&state), multipart).await;
    let event_code = image_load_audit_event(image_acquisition);
    context
        .finish(
            &state.metadata_db,
            event_code,
            image_ref.as_deref().map(|value| ("image", value)),
            json!({ "imageRef": image_ref }),
            false,
            result,
        )
        .await
}

fn image_pull_audit_descriptor(image_acquisition: bool) -> (&'static str, &'static str) {
    if image_acquisition {
        ("docker_image_pulled_from_registry", "image")
    } else {
        ("docker_image_pull", "imagePullTask")
    }
}

fn image_load_audit_event(image_acquisition: bool) -> &'static str {
    if image_acquisition {
        "docker_image_transferred_from_controller"
    } else {
        "docker_image_load"
    }
}

fn validate_image_archive_name(file_name: &str) -> Result<(), AgentError> {
    let normalized = file_name.trim().to_ascii_lowercase();
    if normalized.is_empty() {
        return Err(AgentError::FileMissingName);
    }
    if IMAGE_ARCHIVE_SUFFIXES
        .iter()
        .any(|suffix| normalized.ends_with(suffix))
    {
        return Ok(());
    }
    Err(AgentError::BadRequest(
        "unsupported Docker image archive format".to_string(),
    ))
}

fn validate_image_multipart_field(
    field_name: Option<&str>,
    has_upload: bool,
    file_name: Option<&str>,
) -> Result<bool, AgentError> {
    if field_name != Some("file") {
        return if file_name.is_some() {
            Err(AgentError::BadRequest(
                "unexpected upload file field".to_string(),
            ))
        } else {
            Ok(false)
        };
    }
    if has_upload {
        return Err(AgentError::BadRequest(
            "multiple upload file fields are not allowed".to_string(),
        ));
    }
    validate_image_archive_name(file_name.ok_or(AgentError::FileMissingName)?)?;
    Ok(true)
}

fn ensure_image_upload_present(has_upload: bool) -> Result<(), AgentError> {
    if has_upload {
        Ok(())
    } else {
        Err(AgentError::BadRequest(
            "missing upload file field".to_string(),
        ))
    }
}

fn ensure_image_archive_not_empty(uploaded_bytes: u64) -> Result<(), AgentError> {
    if uploaded_bytes > 0 {
        Ok(())
    } else {
        Err(AgentError::BadRequest(
            "upload file must not be empty".to_string(),
        ))
    }
}

fn checked_image_archive_size(current: u64, chunk_size: usize) -> ApiResult<u64> {
    let next = current
        .checked_add(chunk_size as u64)
        .ok_or_else(image_archive_too_large)?;
    if next > MAX_IMAGE_ARCHIVE_BYTES {
        return Err(image_archive_too_large());
    }
    Ok(next)
}

fn image_archive_too_large() -> ApiError {
    ApiError::new(
        StatusCode::PAYLOAD_TOO_LARGE,
        ErrorCode::FileUploadInvalid,
        "Docker image archive exceeds the 10 GB upload limit",
    )
}

/// 从 Docker 普通输出流中识别未通过结构化错误字段返回的镜像解包失败。
fn image_import_stream_error(message: &str) -> Option<&str> {
    message
        .lines()
        .map(str::trim)
        .find(|line| line.starts_with(IMAGE_UNPACK_ERROR_PREFIX))
}

/// 清理并限制可返回给控制台的 Docker 导入错误，完整内容仍保留在服务端诊断详情中。
fn sanitized_image_import_error(detail: &str) -> String {
    let without_controls = detail
        .chars()
        .map(|character| {
            if character.is_control() {
                ' '
            } else {
                character
            }
        })
        .collect::<String>();
    without_controls
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(MAX_PUBLIC_IMAGE_IMPORT_ERROR_CHARS)
        .collect()
}

/// 构造镜像导入专用错误，使控制台能显示经过清理的 Docker 失败原因。
fn image_import_error(detail: impl Into<String>) -> ApiError {
    let detail = detail.into();
    let public_detail = sanitized_image_import_error(&detail);
    let message = if public_detail.is_empty() {
        "Docker image import failed".to_string()
    } else {
        format!("Docker image import failed: {public_detail}")
    };
    ApiError::bad_gateway(ErrorCode::DockerOperationFailed, message).with_detail(detail)
}

async fn load_image_inner(state: Arc<AppState>, mut multipart: Multipart) -> ApiResult<Response> {
    info!("Starting docker image load");
    let mut upload: Option<TemporaryImageUpload> = None;
    let mut uploaded_bytes = 0_u64;
    while let Some(mut field) = multipart.next_field().await.map_err(AgentError::from)? {
        if !validate_image_multipart_field(field.name(), upload.is_some(), field.file_name())? {
            continue;
        }
        let mut temporary_upload = TemporaryImageUpload::create().await?;
        while let Some(chunk) = field.next().await {
            let bytes = chunk.map_err(|error| AgentError::FileUploadInvalid(error.to_string()))?;
            uploaded_bytes = checked_image_archive_size(uploaded_bytes, bytes.len())?;
            temporary_upload
                .writer_mut()?
                .write_all(&bytes)
                .await
                .map_err(AgentError::FileOperation)?;
        }
        temporary_upload.finish_writing().await?;
        upload = Some(temporary_upload);
    }

    ensure_image_upload_present(upload.is_some())?;
    ensure_image_archive_not_empty(uploaded_bytes)?;
    let upload = upload.expect("upload presence was checked");

    let read_file = upload.open_reader().await?;
    let byte_stream = FramedRead::new(read_file, BytesCodec::new()).map_ok(|bytes| bytes.freeze());

    let docker = state.docker_client().await?;
    let options = ImportImageOptions {
        ..Default::default()
    };

    let mut stream = docker.import_image_stream(options, byte_stream, None);
    let mut logs = Vec::new();

    while let Some(msg) = stream
        .try_next()
        .await
        .map_err(|error| image_import_error(error.to_string()))?
    {
        if let Some(error_msg) = msg.error_detail.and_then(|detail| detail.message) {
            return Err(image_import_error(error_msg));
        }
        if let Some(stream_msg) = msg.stream {
            if let Some(error_msg) = image_import_stream_error(&stream_msg) {
                return Err(image_import_error(error_msg));
            }
            logs.push(stream_msg);
        }
    }

    let log_output = logs.join("");

    Ok(
        ApiResponse::success_with_raw("Docker image loaded successfully", Some(log_output))
            .into_response(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    /// 接收单次 HTTP 请求并返回完整请求头，支持验证代理的 CONNECT 行为。
    async fn mock_http_endpoint() -> (String, tokio::task::JoinHandle<String>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        let task = tokio::spawn(async move {
            tokio::time::timeout(Duration::from_secs(5), async move {
                let (mut stream, _) = listener.accept().await.unwrap();
                let mut headers = Vec::new();
                loop {
                    let byte = stream.read_u8().await.unwrap();
                    headers.push(byte);
                    assert!(headers.len() < 16384);
                    if headers.ends_with(b"\r\n\r\n") {
                        break;
                    }
                }
                stream
                    .write_all(
                        b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}",
                    )
                    .await
                    .unwrap();
                String::from_utf8(headers).unwrap()
            })
            .await
            .unwrap()
        });
        (address, task)
    }

    /// 无法解析的目标仍可通过显式代理访问，搜索和标签路径均保留分页参数。
    #[tokio::test]
    async fn docker_hub_queries_use_explicit_proxy() {
        for path in [
            "/v2/search/repositories/?query=nginx&page=2&page_size=10",
            "/v2/repositories/library/nginx/tags?page=2&page_size=10",
        ] {
            let (proxy, request) = mock_http_endpoint().await;
            let client = build_docker_hub_client(Some(&proxy)).unwrap();
            let target = format!("http://docker-hub.invalid{path}");
            assert!(
                client
                    .get(&target)
                    .send()
                    .await
                    .unwrap()
                    .status()
                    .is_success()
            );
            assert!(
                request
                    .await
                    .unwrap()
                    .starts_with(&format!("GET {target} HTTP/1.1\r\n"))
            );
        }
    }

    /// HTTPS 查询通过代理建立隧道，并携带配置中的代理认证信息。
    #[tokio::test]
    async fn docker_hub_https_uses_authenticated_connect() {
        let (proxy, request) = mock_http_endpoint().await;
        let proxy = proxy.replacen("http://", "http://user:secret@", 1);
        let client = build_docker_hub_client(Some(&proxy)).unwrap();
        // 模拟代理不转发 TLS；只验证隧道请求，不连接真实 Docker Hub。
        assert!(client.get(DOCKER_HUB_SEARCH_URL).send().await.is_err());
        let headers = request.await.unwrap();
        assert!(headers.starts_with("CONNECT hub.docker.com:443 HTTP/1.1\r\n"));
        assert!(
            headers
                .to_lowercase()
                .contains("proxy-authorization: basic dxnlcjpzzwnyzxq=")
        );
    }

    /// 代理不可达时不能绕过代理访问可用目标，错误不包含凭据。
    #[tokio::test]
    async fn docker_hub_proxy_failure_does_not_fall_back() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let unavailable = listener.local_addr().unwrap();
        drop(listener);
        let (target, request) = mock_http_endpoint().await;
        let client =
            build_docker_hub_client(Some(&format!("http://user:secret@{unavailable}"))).unwrap();
        let error = client.get(target).send().await.unwrap_err();
        let message = docker_hub_request_error("search Docker Hub images", &error).to_string();
        assert!(message.contains("connection failed"));
        assert!(!message.contains("secret"));
        assert!(!request.is_finished());
        request.abort();
    }

    /// 在独立子进程中验证环境变量代理和绕过规则不会覆盖应用开关。
    #[tokio::test]
    async fn docker_hub_proxy_ignores_environment() {
        const CHILD: &str = "VEYDECK_DOCKER_PROXY_TEST_CHILD";
        if std::env::var_os(CHILD).is_none() {
            let output = tokio::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "api::docker::images::tests::docker_hub_proxy_ignores_environment",
                    "--nocapture",
                ])
                .env(CHILD, "1")
                .env("HTTP_PROXY", "http://127.0.0.1:1")
                .env("HTTPS_PROXY", "http://127.0.0.1:1")
                .env("ALL_PROXY", "http://127.0.0.1:1")
                .env("http_proxy", "http://127.0.0.1:1")
                .env("https_proxy", "http://127.0.0.1:1")
                .env("all_proxy", "http://127.0.0.1:1")
                .env("NO_PROXY", "docker-hub.invalid")
                .env("no_proxy", "docker-hub.invalid")
                .output()
                .await
                .unwrap();
            assert!(
                output.status.success(),
                "{}\n{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            return;
        }
        let (target, request) = mock_http_endpoint().await;
        assert!(
            build_docker_hub_client(None)
                .unwrap()
                .get(target)
                .send()
                .await
                .unwrap()
                .status()
                .is_success()
        );
        assert!(request.await.unwrap().starts_with("GET / HTTP/1.1"));
        docker_hub_queries_use_explicit_proxy_inner().await;
    }

    /// 验证显式代理不受环境变量 NO_PROXY 绕过。
    async fn docker_hub_queries_use_explicit_proxy_inner() {
        let (proxy, request) = mock_http_endpoint().await;
        let target = "http://docker-hub.invalid/v2/search/repositories/";
        assert!(
            build_docker_hub_client(Some(&proxy))
                .unwrap()
                .get(target)
                .send()
                .await
                .unwrap()
                .status()
                .is_success()
        );
        assert!(
            request
                .await
                .unwrap()
                .starts_with(&format!("GET {target} HTTP/1.1"))
        );
    }

    fn image(id: &str, tags: &[&str], size: i64, containers: i64) -> ImageSummary {
        ImageSummary {
            id: id.to_string(),
            repo_tags: tags.iter().map(|tag| (*tag).to_string()).collect(),
            repo_digests: vec![format!("{id}@sha256:digest")],
            created: 100,
            size,
            containers,
            ..Default::default()
        }
    }

    #[test]
    fn validates_supported_image_archive_names() {
        for file_name in [
            "image.tar",
            "image.tar.gz",
            "image.tgz",
            "image.tar.bz2",
            "image.tbz",
            "image.tbz2",
            "image.tar.xz",
            "image.txz",
            "image.tar.zst",
            "image.tzst",
            "IMAGE.TAR.GZ",
        ] {
            assert!(
                validate_image_archive_name(file_name).is_ok(),
                "{file_name}"
            );
        }
        for file_name in ["", "image.zip", "image.tar.txt", "image.gz"] {
            assert!(
                validate_image_archive_name(file_name).is_err(),
                "{file_name}"
            );
        }
    }

    #[test]
    fn requires_exactly_one_named_image_upload_field() {
        assert!(validate_image_multipart_field(Some("file"), false, Some("image.tar")).unwrap());
        assert!(validate_image_multipart_field(Some("file"), true, Some("image.tar")).is_err());
        assert!(validate_image_multipart_field(Some("file"), false, None).is_err());
        assert!(
            validate_image_multipart_field(Some("unexpected"), false, Some("image.tar")).is_err()
        );
        assert!(!validate_image_multipart_field(Some("metadata"), false, None).unwrap());
        assert!(ensure_image_upload_present(false).is_err());
        assert!(ensure_image_upload_present(true).is_ok());
    }

    #[test]
    fn enforces_image_archive_size_and_non_empty_content() {
        assert_eq!(
            checked_image_archive_size(MAX_IMAGE_ARCHIVE_BYTES - 1, 1).unwrap(),
            MAX_IMAGE_ARCHIVE_BYTES
        );
        let error = checked_image_archive_size(MAX_IMAGE_ARCHIVE_BYTES, 1).unwrap_err();
        assert_eq!(error.status, StatusCode::PAYLOAD_TOO_LARGE);
        assert!(ensure_image_archive_not_empty(0).is_err());
        assert!(ensure_image_archive_not_empty(1).is_ok());
    }

    #[test]
    fn recognizes_unstructured_image_unpack_failure() {
        let message = concat!(
            "Loaded image: example/app:latest\n",
            "Error unpacking image example/app:latest: mismatched image rootfs and manifest layers\n"
        );

        assert_eq!(
            image_import_stream_error(message),
            Some(
                "Error unpacking image example/app:latest: mismatched image rootfs and manifest layers"
            )
        );
        assert_eq!(
            image_import_stream_error("Loaded image: example/error-reporter:latest\n"),
            None
        );
    }

    #[test]
    fn exposes_sanitized_and_bounded_image_import_error() {
        let detail = format!(
            "Error unpacking image example/app:latest:\ninvalid\0metadata {}",
            "x".repeat(MAX_PUBLIC_IMAGE_IMPORT_ERROR_CHARS * 2)
        );
        let error = image_import_error(detail.clone());
        let message = error.message.as_ref();
        let public_detail = message
            .strip_prefix("Docker image import failed: ")
            .expect("public import error must include its reason");

        assert_eq!(error.status, StatusCode::BAD_GATEWAY);
        assert_eq!(error.code, ErrorCode::DockerOperationFailed);
        assert_eq!(error.detail.as_deref(), Some(detail.as_str()));
        assert!(!public_detail.chars().any(char::is_control));
        assert!(public_detail.contains("invalid metadata"));
        assert_eq!(
            public_detail.chars().count(),
            MAX_PUBLIC_IMAGE_IMPORT_ERROR_CHARS
        );
    }

    #[tokio::test]
    async fn temporary_image_upload_is_removed_on_drop() {
        let upload = TemporaryImageUpload::create().await.unwrap();
        let path = upload.path.clone();
        assert!(path.exists());
        drop(upload);
        assert!(!path.exists());
    }

    #[test]
    fn normalizes_and_sorts_image_summaries() {
        let result = normalized_image_list(vec![
            image("sha256:z", &["zeta:latest"], 20, 0),
            image("sha256:a", &[], 10, 2),
            image("sha256:b", &["Alpha:1"], 30, 1),
        ]);

        assert_eq!(result[0].tags, vec!["Alpha:1"]);
        assert_eq!(result[1].id, "sha256:a");
        assert!(result[1].dangling);
        assert_eq!(result[1].container_count, 2);
        assert_eq!(result[2].container_count, 0);
    }

    #[test]
    fn extracts_stable_container_reference_names() {
        let containers = vec![
            ContainerSummary {
                id: Some("bbbbbbbbbbbb999".to_string()),
                names: Some(vec!["/zeta".to_string()]),
                ..Default::default()
            },
            ContainerSummary {
                id: Some("aaaaaaaaaaaa888".to_string()),
                names: None,
                ..Default::default()
            },
        ];

        assert_eq!(
            image_reference_names(&containers),
            vec!["aaaaaaaaaaaa".to_string(), "zeta".to_string()]
        );
    }

    #[test]
    fn controller_image_operations_use_semantic_audit_events() {
        assert_eq!(
            image_load_audit_event(true),
            "docker_image_transferred_from_controller"
        );
        assert_eq!(
            image_pull_audit_descriptor(true),
            ("docker_image_pulled_from_registry", "image")
        );
        assert_eq!(image_load_audit_event(false), "docker_image_load");
    }

    #[test]
    fn rejects_image_referenced_by_containers() {
        let error = ensure_image_unused(&["app".to_string()]).expect_err("image must be in use");

        assert_eq!(error.status, axum::http::StatusCode::CONFLICT);
        assert_eq!(error.code, ErrorCode::DockerImageInUse);
    }

    #[test]
    fn splits_registry_port_and_tag() {
        assert_eq!(
            split_registry_image_ref("registry.local:5000/team/app:1.2.3"),
            (
                "registry.local:5000/team/app".to_string(),
                Some("1.2.3".to_string())
            )
        );
        assert_eq!(
            split_registry_image_ref("registry.local:5000/team/app"),
            (
                "registry.local:5000/team/app".to_string(),
                Some("latest".to_string())
            )
        );
        assert_eq!(
            split_registry_image_ref("team/app@sha256:0123456789abcdef"),
            (
                "team/app".to_string(),
                Some("sha256:0123456789abcdef".to_string())
            )
        );
    }

    /// 摘要引用从解析、任务响应直到 Engine 参数均保持相同目标。
    #[test]
    fn digest_pull_target_is_preserved_through_progress_and_engine_options() {
        let digest = "sha256:a7675fcee220f59b4a99f7098c06a0d5d999c2c0ee37c0211efb780536e5cb20";
        for name in [
            "nginx",
            "nginx:1.30.6-trixie",
            "docker.io/library/nginx:1.30.6-trixie",
        ] {
            let target = parse_registry_pull_target(&format!("{name}@{digest}"), None).unwrap();
            assert!(target.image_ref.ends_with(digest));
            assert_eq!(
                split_registry_image_ref(&target.image_ref),
                ("library/nginx".into(), Some(digest.into()))
            );
            let task = ImagePullTask {
                target: target.clone(),
                status: ImagePullStatus::Pending,
                progress_percent: 0,
                status_text: None,
                error: None,
                layers: HashMap::new(),
                cancel: Arc::new(AtomicBool::new(false)),
            };
            let progress = serde_json::to_value(task.to_response("task-1".into())).unwrap();
            assert_eq!(progress["imageRef"], target.image_ref);
            assert_eq!(progress["tag"], serde_json::to_value(&target.tag).unwrap());
        }
    }

    /// 普通版本仍按现有优先级工作，非法摘要及混用参数不能降级到标签。
    #[test]
    fn pull_target_rejects_invalid_digests_and_conflicting_tags() {
        assert_eq!(
            parse_registry_pull_target("nginx", None).unwrap().image_ref,
            "library/nginx:latest"
        );
        assert_eq!(
            parse_registry_pull_target("nginx:1.30", Some("1.30.6-trixie"))
                .unwrap()
                .image_ref,
            "library/nginx:1.30.6-trixie"
        );
        for reference in [
            "nginx@sha256:",
            "nginx@sha256:abc",
            "nginx@sha512:abc",
            "nginx@sha256:xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
            "nginx@sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa@other",
            "nginx @sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        ] {
            assert!(
                parse_registry_pull_target(reference, None).is_err(),
                "{reference}"
            );
        }
        let digest = format!("nginx@sha256:{}", "a".repeat(64));
        assert!(parse_registry_pull_target(&digest, Some("latest")).is_err());
        assert!(parse_registry_pull_target(&digest, Some(" ")).is_ok());
        assert!(parse_registry_pull_target("registry.example.com/team/app:1", None).is_err());
    }

    #[test]
    fn parses_official_docker_hub_image() {
        let image_ref = parse_docker_hub_image_ref("nginx").expect("image ref should parse");

        assert_eq!(image_ref.repository_ref(), "library/nginx");
        assert_eq!(image_ref.display_name(), "nginx");
        assert_eq!(image_ref.requested_tag, None);
    }

    #[test]
    fn parses_namespace_image_with_tag() {
        let image_ref =
            parse_docker_hub_image_ref("aaa/bbb:0.1.0").expect("image ref should parse");

        assert_eq!(image_ref.repository_ref(), "aaa/bbb");
        assert_eq!(image_ref.display_name(), "aaa/bbb");
        assert_eq!(image_ref.requested_tag.as_deref(), Some("0.1.0"));
    }

    #[test]
    fn strips_docker_io_registry_prefix() {
        let image_ref =
            parse_docker_hub_image_ref("docker.io/aaa/bbb:latest").expect("image ref should parse");

        assert_eq!(image_ref.repository_ref(), "aaa/bbb");
        assert_eq!(image_ref.requested_tag.as_deref(), Some("latest"));
    }

    #[test]
    fn rejects_non_docker_hub_registry() {
        let result = parse_docker_hub_image_ref("registry.example.com/aaa/bbb:latest");

        assert!(result.is_err());
    }
}
