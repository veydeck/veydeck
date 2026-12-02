//! Docker 镜像关联容器计数的补全逻辑。

use std::collections::HashMap;

use bollard::{Docker, errors::Error, models::ImageSummary, query_parameters};

/// 保留 Docker 的有效计数，仅为未计算的镜像补全包含已停止容器的引用数量。
pub async fn fill_missing_image_container_counts(
    docker: &Docker,
    images: &mut [ImageSummary],
) -> Result<(), Error> {
    // Docker 26（已在 26.0.0-rc3 验证）的镜像列表可能返回 Containers = -1，
    // 表示未计算，而非没有容器。仅在出现负数时查询一次全部容器，避免误显示为 0。
    if !images.iter().any(|image| image.containers < 0) {
        return Ok(());
    }

    let options = query_parameters::ListContainersOptionsBuilder::new()
        .all(true)
        .build();
    // 查询失败必须向上传递，不能将未知的引用数量当成 0。
    let containers = docker.list_containers(Some(options)).await?;
    let mut counts = HashMap::<_, i64>::new();
    for container in containers {
        if let Some(image_id) = container.image_id {
            *counts.entry(image_id).or_default() += 1;
        }
    }
    for image in images.iter_mut().filter(|image| image.containers < 0) {
        image.containers = counts.get(&image.id).copied().unwrap_or(0);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    /// 构造镜像摘要，模拟不同版本 Docker 返回的计数。
    fn image(id: &str, containers: i64) -> ImageSummary {
        ImageSummary {
            id: id.to_string(),
            containers,
            ..Default::default()
        }
    }

    /// 模拟只接收一次容器查询的 Docker API，并返回收到的请求头。
    async fn mock_docker(status: &str, body: &str) -> (Docker, tokio::task::JoinHandle<String>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let docker = Docker::connect_with_http(
            &format!("http://{}", listener.local_addr().unwrap()),
            5,
            bollard::API_DEFAULT_VERSION,
        )
        .unwrap();
        let response = format!(
            "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        let task = tokio::spawn(async move {
            tokio::time::timeout(std::time::Duration::from_secs(5), async move {
                let (mut stream, _) = listener.accept().await.unwrap();
                let mut request = Vec::new();
                while !request.ends_with(b"\r\n\r\n") {
                    request.push(stream.read_u8().await.unwrap());
                    assert!(request.len() < 16384);
                }
                stream.write_all(response.as_bytes()).await.unwrap();
                String::from_utf8(request).unwrap()
            })
            .await
            .unwrap()
        });
        (docker, task)
    }

    /// 一次查询补全多个负数计数，包含运行与停止容器，并保留有效计数。
    #[tokio::test]
    async fn fills_unknown_counts_from_all_containers() {
        let (docker, request) = mock_docker(
            "200 OK",
            r#"[{"ImageID":"sha256:a","State":"running"},{"ImageID":"sha256:a","State":"exited"},{"ImageID":"sha256:b","State":"created"},{"ImageID":"sha256:ab","State":"running"}]"#,
        )
        .await;
        let mut images = vec![
            image("sha256:a", -1),
            image("sha256:b", -2),
            image("sha256:unused", -1),
            image("sha256:known", 14),
            image("sha256:ab", 0),
        ];
        fill_missing_image_container_counts(&docker, &mut images)
            .await
            .unwrap();
        assert_eq!(
            images
                .iter()
                .map(|image| image.containers)
                .collect::<Vec<_>>(),
            vec![2, 1, 0, 14, 0]
        );
        let request = request.await.unwrap();
        assert!(request.starts_with("GET /"));
        assert!(request.contains("/containers/json?"));
        assert!(request.contains("all=true"));
    }

    /// 全部计数有效或列表为空时，不应访问 Docker 容器接口。
    #[tokio::test]
    async fn skips_container_query_for_known_counts() {
        let docker =
            Docker::connect_with_http("http://127.0.0.1:0", 1, bollard::API_DEFAULT_VERSION)
                .unwrap();
        let mut images = vec![image("sha256:a", 0), image("sha256:b", 14)];
        fill_missing_image_container_counts(&docker, &mut images)
            .await
            .unwrap();
        fill_missing_image_container_counts(&docker, &mut [])
            .await
            .unwrap();
        assert_eq!(images[0].containers, 0);
        assert_eq!(images[1].containers, 14);
    }

    /// 模拟 Docker 26 与 29，确保镜像列表和计数查询都使用协商后的 API 路径。
    #[tokio::test]
    async fn image_counts_use_negotiated_api_versions() {
        for version in ["1.45", "1.57"] {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let docker = Docker::connect_with_http(
                &format!("http://{}", listener.local_addr().unwrap()),
                5,
                bollard::API_DEFAULT_VERSION,
            )
            .unwrap();
            let responses = [
                serde_json::json!({"ApiVersion": version}).to_string(),
                serde_json::to_string(&vec![image("sha256:a", -1)]).unwrap(),
                r#"[{"ImageID":"sha256:a","State":"running"},{"ImageID":"sha256:a","State":"exited"}]"#.to_string(),
            ];
            let requests = tokio::spawn(async move {
                tokio::time::timeout(std::time::Duration::from_secs(5), async move {
                    let mut requests = Vec::new();
                    for body in responses {
                        let (mut stream, _) = listener.accept().await.unwrap();
                        let mut request = Vec::new();
                        while !request.ends_with(b"\r\n\r\n") {
                            request.push(stream.read_u8().await.unwrap());
                            assert!(request.len() < 16384);
                        }
                        requests.push(String::from_utf8(request).unwrap());
                        let response = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                            body.len()
                        );
                        stream.write_all(response.as_bytes()).await.unwrap();
                    }
                    requests
                })
                .await
                .unwrap()
            });
            let docker = docker.negotiate_version().await.unwrap();
            let mut images = docker
                .list_images(Some(query_parameters::ListImagesOptions::default()))
                .await
                .unwrap();
            fill_missing_image_container_counts(&docker, &mut images)
                .await
                .unwrap();
            assert_eq!(images[0].containers, 2);
            let requests = requests.await.unwrap();
            assert!(requests[0].starts_with("GET /version HTTP/1.1"));
            assert!(requests[1].starts_with(&format!("GET /v{version}/images/json?")));
            assert!(requests[2].starts_with(&format!("GET /v{version}/containers/json?")));
            assert!(requests[2].contains("all=true"));
        }
    }

    /// 容器查询失败时保留未知计数并返回错误，避免伪造零引用。
    #[tokio::test]
    async fn propagates_container_query_failure() {
        let (docker, request) =
            mock_docker("500 Internal Server Error", r#"{"message":"unavailable"}"#).await;
        let mut images = vec![image("sha256:a", -1)];
        assert!(
            fill_missing_image_container_counts(&docker, &mut images)
                .await
                .is_err()
        );
        assert_eq!(images[0].containers, -1);
        request.await.unwrap();
    }
}
