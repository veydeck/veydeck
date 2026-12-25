//! 用临时文件、内存任务库和回环接收端验证导入行为。
use super::*;
use crate::services::suite_imports::initialize;
use axum::{body::to_bytes, extract::Request};
use veydeck_contracts::files::TrafficImportStatus;
use veydeck_contracts::files::{
    FileCapabilities, FileEntrySummary, FileManagement, FileManagementKind,
};

/// 构造具有真实能力与版本的普通抓包文件详情。
fn capture(name: &str, size: u64) -> FileEntryDetail {
    FileEntryDetail {
        summary: FileEntrySummary {
            name: name.to_owned(),
            path: format!("/tmp/{name}"),
            kind: FileEntryKind::File,
            size_bytes: Some(size),
            revision: "revision-1".to_owned(),
            modified_at: None,
            created_at: None,
            management: FileManagement {
                kind: FileManagementKind::Custom,
                owner_name: None,
                manage_via: None,
            },
            capabilities: FileCapabilities {
                can_read: true,
                ..Default::default()
            },
            symlink_target: None,
            symlink_target_kind: None,
            symlink_target_capabilities: None,
            symlink_error: None,
        },
        mode: 0o100644,
        uid: 0,
        gid: 0,
        user_name: None,
        group_name: None,
        accessed_at: None,
        allocated_bytes: 0,
    }
}

/// 两种扩展名不区分大小写，边界大小合法，链接和不可读源被拒绝。
#[test]
fn validates_capture_kind_permissions_and_limit() {
    for name in ["a.pcap", "a.PCAPNG", "a.PcAp"] {
        assert!(validate_capture(&capture(name, MAX_CAPTURE_BYTES)).is_ok());
    }
    assert!(validate_capture(&capture("a.pcap", MAX_CAPTURE_BYTES + 1)).is_err());
    assert!(validate_capture(&capture("a.txt", 1)).is_err());
    let mut detail = capture("a.pcap", 1);
    detail.summary.kind = FileEntryKind::Symlink;
    assert!(validate_capture(&detail).is_err());
    detail.summary.kind = FileEntryKind::Directory;
    assert!(validate_capture(&detail).is_err());
    detail.summary.kind = FileEntryKind::File;
    detail.summary.capabilities.can_read = false;
    assert!(validate_capture(&detail).is_err());
}

/// 无 Content-Length 的流式表单可被真实 multipart 提取器接收并保留文件名。
#[tokio::test]
async fn capture_upload_is_a_valid_streaming_multipart() {
    use axum::extract::{FromRequest, Multipart};
    let boundary = "veydeck-test-boundary";
    let start = Bytes::from(format!(
        "--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"抓包.PCAPNG\"\r\nContent-Type: application/octet-stream\r\n\r\n"
    ));
    let end = Bytes::from(format!("\r\n--{boundary}--\r\n"));
    let body = capture_multipart_body(
        Body::from(Bytes::from_static(b"capture-content")),
        15,
        start,
        end,
        async { Ok(()) },
    );
    let request = Request::builder()
        .method(Method::POST)
        .header(
            header::CONTENT_TYPE,
            format!("multipart/form-data; boundary={boundary}"),
        )
        .body(body)
        .unwrap();
    let mut multipart = Multipart::from_request(request, &()).await.unwrap();
    let file = multipart.next_field().await.unwrap().unwrap();
    assert_eq!(file.name(), Some("file"));
    assert_eq!(file.file_name(), Some("抓包.PCAPNG"));
    assert_eq!(file.bytes().await.unwrap(), "capture-content");
    assert!(multipart.next_field().await.unwrap().is_none());
}

/// 按小块传输恰好 512 MiB 时成功，额外字节在流中被拒绝而无需聚合文件。
#[tokio::test]
async fn stream_enforces_exact_capture_limit() {
    for extra in [false, true] {
        let chunk = Bytes::from(vec![0_u8; 1024 * 1024]);
        let chunks = (0..512).map(move |_| Ok::<_, io::Error>(chunk.clone()));
        let source = futures_util::stream::iter(chunks).chain(futures_util::stream::iter(
            extra.then_some(Ok::<_, io::Error>(Bytes::from_static(b"x"))),
        ));
        let body = capture_multipart_body(
            Body::from_stream(source),
            MAX_CAPTURE_BYTES,
            Bytes::new(),
            Bytes::new(),
            async { Ok(()) },
        );
        let mut stream = body.into_data_stream();
        let mut count = 0_u64;
        let mut failed = false;
        while let Some(chunk) = stream.next().await {
            match chunk {
                Ok(chunk) => count += chunk.len() as u64,
                Err(_) => {
                    failed = true;
                    break;
                }
            }
        }
        assert_eq!(count, MAX_CAPTURE_BYTES);
        assert_eq!(failed, extra);
    }
}

/// 先发出表单头再读取源流，只有长度和版本校验通过才发送结束标记。
#[tokio::test]
async fn multipart_stream_rejects_truncation_growth_and_revision_changes() {
    let body = capture_multipart_body(
        Body::from("abc"),
        3,
        Bytes::from("header"),
        Bytes::from("footer"),
        async { Ok(()) },
    );
    assert_eq!(to_bytes(body, 1024).await.unwrap(), "headerabcfooter");
    for size in [2, 4] {
        let body = capture_multipart_body(
            Body::from("abc"),
            size,
            Bytes::new(),
            Bytes::from("footer"),
            async { Ok(()) },
        );
        assert!(to_bytes(body, 1024).await.is_err());
    }
    let body = capture_multipart_body(
        Body::from("abc"),
        3,
        Bytes::new(),
        Bytes::from("footer"),
        async { Err(ApiError::conflict(ErrorCode::FileChanged, "changed")) },
    );
    assert!(to_bytes(body, 1024).await.is_err());
    let source = Body::from_stream(futures_util::stream::pending::<Result<Bytes, io::Error>>());
    let mut stream =
        capture_multipart_body(source, 3, Bytes::from("header"), Bytes::new(), async {
            Ok(())
        })
        .into_data_stream();
    assert_eq!(
        tokio::time::timeout(std::time::Duration::from_secs(1), stream.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap(),
        "header"
    );
}

/// 每个测试持有独立任务库，无需真实 Docker 或流量数据。
fn fixture() -> CreateTrafficImport {
    CreateTrafficImport {
        task_id: Uuid::now_v7().to_string(),
        path: "/example.pcap".into(),
        revision: "version".into(),
        target_project: "packet".into(),
        target_instance_id: "packet-1".into(),
    }
}

/// 任务重试不能重复调度，其他用户不能读取或取消。
#[tokio::test]
async fn import_is_idempotent_and_owned() {
    let pool = crate::test_support::setup_test_db().await;
    let request = fixture();
    let id = &request.task_id;
    assert!(enqueue(&pool, 1, &request, 100).await.unwrap().1);
    assert!(!enqueue(&pool, 1, &request, 100).await.unwrap().1);
    assert!(enqueue(&pool, 1, &fixture(), 100).await.is_err());
    assert!(enqueue(&pool, 2, &request, 100).await.is_err());
    assert_eq!(suite_imports::active(&pool, 1).await.unwrap().len(), 1);
    assert!(suite_imports::active(&pool, 2).await.unwrap().is_empty());
    assert!(get(&pool, 2, id).await.is_err());
    assert!(cancel_owned(&pool, 2, id).await.is_err());
    assert_eq!(
        cancel_owned(&pool, 1, id).await.unwrap().status,
        TrafficImportStatus::Cancelled
    );
    assert!(begin(&pool, id).await.is_err());
    assert!(enqueue(&pool, 1, &fixture(), 100).await.unwrap().1);
}

/// 取消和提交分别胜出时，迟到的写入均不能改变既有事实。
#[tokio::test]
async fn cancellation_and_commit_are_exclusive() {
    let pool = crate::test_support::setup_test_db().await;
    for cancel_first in [true, false] {
        let req = fixture();
        let id = &req.task_id;
        enqueue(&pool, 1, &req, 100).await.unwrap();
        begin(&pool, id).await.unwrap();
        progress(&pool, id, 40, false).await.unwrap();
        assert!(progress(&pool, id, 39, false).await.is_err());
        assert!(progress(&pool, id, 40, true).await.is_err());
        assert!(progress(&pool, id, 101, true).await.is_err());
        if cancel_first {
            cancel_owned(&pool, 1, id).await.unwrap();
            assert!(progress(&pool, id, 100, true).await.is_err());
            finish(&pool, id, Err(ApiError::validation("late error")))
                .await
                .unwrap();
            let snapshot = get(&pool, 1, id).await.unwrap();
            assert_eq!(snapshot.status, TrafficImportStatus::Cancelled);
            assert_eq!(snapshot.transferred_bytes, 40);
        } else {
            progress(&pool, id, 100, true).await.unwrap();
            assert_eq!(
                cancel_owned(&pool, 1, id).await.unwrap().status,
                TrafficImportStatus::Committing
            );
            finish(&pool, id, Ok("result".into())).await.unwrap();
            initialize(&pool).await.unwrap();
            assert_eq!(
                get(&pool, 1, id).await.unwrap().import_id.as_deref(),
                Some("result")
            );
        }
    }
}

/// Agent 重启后不盲目重复投递，释放路径让用户可重新提交。
#[tokio::test]
async fn interrupted_import_is_not_replayed() {
    let pool = crate::test_support::setup_test_db().await;
    let req = fixture();
    enqueue(&pool, 1, &req, 100).await.unwrap();
    begin(&pool, &req.task_id).await.unwrap();
    progress(&pool, &req.task_id, 100, true).await.unwrap();
    initialize(&pool).await.unwrap();
    assert_eq!(
        get(&pool, 1, &req.task_id).await.unwrap().status,
        TrafficImportStatus::Failed
    );
    assert!(enqueue(&pool, 1, &fixture(), 100).await.unwrap().1);
}

/// 真实读取临时文件并向本机模拟套件流式上传，接收端只处理当前分块。
#[tokio::test]
async fn local_file_stream_reaches_target_without_master() {
    use axum::{
        Router,
        extract::{DefaultBodyLimit, Multipart},
        routing::post,
    };
    const SIZE: usize = 3 * 1024 * 1024 + 1;
    let pool = crate::test_support::setup_test_db().await;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("test.pcap");
    tokio::fs::write(&path, vec![42; SIZE]).await.unwrap();
    let mut request = fixture();
    request.path = path.to_string_lossy().into_owned();
    request.revision = files::revision(&tokio::fs::metadata(&path).await.unwrap());
    enqueue(&pool, 1, &request, SIZE as u64).await.unwrap();
    begin(&pool, &request.task_id).await.unwrap();
    let app = Router::new()
        .route(
            "/api/pcaps",
            post(|mut multipart: Multipart| async move {
                let mut file = multipart.next_field().await.unwrap().unwrap();
                assert_eq!(file.file_name(), Some("test.pcap"));
                let mut received = 0;
                while let Some(chunk) = file.chunk().await.unwrap() {
                    assert!(chunk.iter().all(|b| *b == 42));
                    received += chunk.len();
                }
                assert_eq!(received, SIZE);
                Json(serde_json::json!({"id":"result-1"}))
            }),
        )
        .layer(DefaultBodyLimit::max(SIZE + 4096));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/api/pcaps", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let result = upload_file(&pool, &request, SIZE as u64, client.post(url), async {
        Ok(())
    })
    .await
    .unwrap();
    assert_eq!(result, "result-1");
    let snapshot = get(&pool, 1, &request.task_id).await.unwrap();
    assert_eq!(snapshot.transferred_bytes, SIZE as u64);
    assert_eq!(snapshot.status, TrafficImportStatus::Committing);
    server.abort();
    tokio::fs::write(&path, b"replacement").await.unwrap();
    assert!(source(&pool, &request).await.is_err());
}

/// 响应缺少文件标识、过大或被目标拒绝时不得打开解析窗口。
#[tokio::test]
async fn rejects_untrusted_import_responses() {
    for (code, body) in [(413, vec![]), (200, b"{}".to_vec()), (200, vec![0; 65537])] {
        let response = axum::http::Response::builder()
            .status(code)
            .body(body)
            .unwrap();
        assert!(read_result(response.into()).await.is_err());
    }
}

/// 两个窗口只调度一次。来源、成品、目标和操作者任一变化都不能误复用任务。
#[tokio::test]
async fn capture_imports_share_only_the_same_active_artifact() {
    use suite_imports::enqueue_capture;
    use veydeck_contracts::files::{CaptureEndpoints, CaptureImport};
    let pool = crate::test_support::setup_test_db().await;
    let id = || Uuid::now_v7().to_string();
    let first = CaptureImport {
        endpoints: CaptureEndpoints {
            source_instance_id: id(),
            source_project: "sim".into(),
            target_instance_id: id(),
            target_project: "packet".into(),
        },
        task_id: id(),
        artifact_id: id(),
    };
    let mut next = CaptureImport {
        endpoints: first.endpoints.clone(),
        task_id: id(),
        artifact_id: first.artifact_id.clone(),
    };
    let (a, b) = tokio::join!(
        enqueue_capture(&pool, 1, &first),
        enqueue_capture(&pool, 1, &next)
    );
    let (a, created) = a.unwrap();
    let (b, other_created) = b.unwrap();
    assert_ne!(created, other_created);
    assert_eq!(a.task_id, b.task_id);
    assert_eq!(a.artifact_id.as_ref(), Some(&first.artifact_id));
    assert!(enqueue_capture(&pool, 2, &next).await.is_err());
    assert!(get(&pool, 2, &a.task_id).await.is_err());
    next.task_id = id();
    next.endpoints.target_instance_id = id();
    assert!(enqueue_capture(&pool, 1, &next).await.unwrap().1);
    next.task_id = id();
    next.endpoints = first.endpoints.clone();
    next.endpoints.source_instance_id = id();
    assert!(enqueue_capture(&pool, 1, &next).await.unwrap().1);
    next.task_id = id();
    next.endpoints = first.endpoints.clone();
    next.artifact_id = id();
    assert!(enqueue_capture(&pool, 1, &next).await.unwrap().1);
    next.task_id = a.task_id.clone();
    assert!(enqueue_capture(&pool, 1, &next).await.is_err());
    suite_imports::set_capture_metadata(&pool, &a.task_id, 44, "veydeck-80-1.pcap")
        .await
        .unwrap();
    begin(&pool, &a.task_id).await.unwrap();
    progress(&pool, &a.task_id, 44, true).await.unwrap();
    finish(&pool, &a.task_id, Ok(id())).await.unwrap();
    next.artifact_id = first.artifact_id;
    let replay = enqueue_capture(&pool, 1, &next).await.unwrap();
    assert!(!replay.1);
    assert_eq!(replay.0.status, TrafficImportStatus::Completed);
    next.task_id = id();
    assert!(enqueue_capture(&pool, 1, &next).await.unwrap().1);
}
