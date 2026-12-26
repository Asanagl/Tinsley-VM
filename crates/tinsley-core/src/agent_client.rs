use std::time::Duration;

use reqwest::header::{AUTHORIZATION, CONTENT_TYPE, HeaderMap, HeaderValue};
use url::Url;

use crate::arch::{
    AgentDesktopState, AgentHealthzWire, AgentTransport, AptMirrorRequest, AptMirrorResponse,
    CaptureStartRequest, CaptureStartResponse, CaptureStopResponse, CoreError, CoreResult,
    DesktopMode, DesktopModeRequest, ExecRequest, ExecResponse, FileListResponse,
    FileUploadResponse, PackageCatalogResponse, PackageInstallRequest, PackageInstallResponse,
    PackageSearchResponse, ProxyConfigRequest, ProxyConfigResponse, ShellSetupResponse,
    async_trait,
};

/// Authenticated HTTP/WS client for Guest `tinsley-agent` (`127.0.0.1:<agent_port>` -> `:7700`).
#[derive(Debug, Clone)]
pub struct AgentClient {
    agent_port: u16,
    base_url: String,
    token: String,
    http: reqwest::Client,
}

impl AgentClient {
    pub fn new(agent_port: u16, token: impl Into<String>) -> CoreResult<Self> {
        let token = token.into();
        let mut headers = HeaderMap::new();
        let auth_val = HeaderValue::from_str(&format!("Bearer {token}"))
            .map_err(|e| CoreError::ConfigError(format!("invalid bearer token: {e}")))?;
        headers.insert(AUTHORIZATION, auth_val);

        let http = reqwest::Client::builder()
            .no_proxy()
            .default_headers(headers)
            .connect_timeout(Duration::from_secs(3))
            .timeout(Duration::from_secs(60))
            .build()
            .map_err(|e| CoreError::AgentError {
                status: None,
                message: e.to_string(),
            })?;

        Ok(Self {
            agent_port,
            base_url: format!("http://127.0.0.1:{agent_port}"),
            token,
            http,
        })
    }

    pub fn agent_port(&self) -> u16 {
        self.agent_port
    }

    pub fn token(&self) -> &str {
        &self.token
    }

    fn endpoint(&self, path: &str) -> String {
        format!("{}{}", self.base_url, path)
    }

    async fn decode_response<T: serde::de::DeserializeOwned>(
        resp: reqwest::Response,
    ) -> CoreResult<T> {
        let status = resp.status();
        if !status.is_success() {
            let code = status.as_u16();
            let text = resp.text().await.unwrap_or_default();
            return Err(CoreError::AgentError {
                status: Some(code),
                message: if text.is_empty() {
                    status.to_string()
                } else {
                    text
                },
            });
        }
        resp.json::<T>().await.map_err(|e| CoreError::AgentError {
            status: Some(status.as_u16()),
            message: format!("failed to decode JSON response: {e}"),
        })
    }
}

#[async_trait]
impl AgentTransport for AgentClient {
    async fn healthz(&self) -> CoreResult<AgentHealthzWire> {
        let resp = self
            .http
            .get(self.endpoint("/v1/healthz"))
            .timeout(Duration::from_secs(5))
            .send()
            .await
            .map_err(|e| CoreError::AgentError {
                status: None,
                message: e.to_string(),
            })?;
        Self::decode_response(resp).await
    }

    async fn exec(&self, req: &ExecRequest) -> CoreResult<ExecResponse> {
        let resp = self
            .http
            .post(self.endpoint("/v1/exec"))
            .json(req)
            .send()
            .await
            .map_err(|e| CoreError::AgentError {
                status: None,
                message: e.to_string(),
            })?;
        Self::decode_response(resp).await
    }

    async fn desktop_start(&self, mode: DesktopMode) -> CoreResult<AgentDesktopState> {
        let body = DesktopModeRequest { mode };
        let resp = self
            .http
            .post(self.endpoint("/v1/desktop/start"))
            .json(&body)
            .send()
            .await
            .map_err(|e| CoreError::AgentError {
                status: None,
                message: e.to_string(),
            })?;
        Self::decode_response(resp).await
    }

    async fn desktop_stop(&self) -> CoreResult<AgentDesktopState> {
        let resp = self
            .http
            .post(self.endpoint("/v1/desktop/stop"))
            .json(&serde_json::json!({}))
            .send()
            .await
            .map_err(|e| CoreError::AgentError {
                status: None,
                message: e.to_string(),
            })?;
        Self::decode_response(resp).await
    }

    async fn desktop_switch_mode(&self, mode: DesktopMode) -> CoreResult<AgentDesktopState> {
        let body = DesktopModeRequest { mode };
        let resp = self
            .http
            .post(self.endpoint("/v1/desktop/mode"))
            .json(&body)
            .send()
            .await
            .map_err(|e| CoreError::AgentError {
                status: None,
                message: e.to_string(),
            })?;
        Self::decode_response(resp).await
    }

    async fn select_apt_mirror(&self, req: &AptMirrorRequest) -> CoreResult<AptMirrorResponse> {
        let resp = self
            .http
            .post(self.endpoint("/v1/apt/mirror"))
            .json(req)
            .send()
            .await
            .map_err(|e| CoreError::AgentError {
                status: None,
                message: e.to_string(),
            })?;
        Self::decode_response(resp).await
    }

    async fn set_network_proxy(&self, req: &ProxyConfigRequest) -> CoreResult<ProxyConfigResponse> {
        let resp = self
            .http
            .post(self.endpoint("/v1/network/proxy"))
            .json(req)
            .send()
            .await
            .map_err(|e| CoreError::AgentError {
                status: None,
                message: e.to_string(),
            })?;
        Self::decode_response(resp).await
    }

    async fn list_files(&self, path: &str) -> CoreResult<FileListResponse> {
        let mut url =
            Url::parse(&self.endpoint("/v1/files")).map_err(|e| CoreError::AgentError {
                status: None,
                message: e.to_string(),
            })?;
        url.query_pairs_mut().append_pair("path", path);

        let resp = self
            .http
            .get(url)
            .send()
            .await
            .map_err(|e| CoreError::AgentError {
                status: None,
                message: e.to_string(),
            })?;
        Self::decode_response(resp).await
    }

    async fn upload_file(
        &self,
        remote_path: &str,
        data: Vec<u8>,
    ) -> CoreResult<FileUploadResponse> {
        let rel_path = normalize_upload_rel_path(remote_path)?;

        let mut url =
            Url::parse(&self.endpoint("/v1/files/upload")).map_err(|e| CoreError::AgentError {
                status: None,
                message: e.to_string(),
            })?;
        url.query_pairs_mut().append_pair("path", &rel_path);

        let resp = self
            .http
            .post(url)
            .header(CONTENT_TYPE, "application/octet-stream")
            .body(data)
            .send()
            .await
            .map_err(|e| CoreError::AgentError {
                status: None,
                message: e.to_string(),
            })?;
        Self::decode_response(resp).await
    }

    async fn download_file(&self, remote_path: &str) -> CoreResult<Vec<u8>> {
        let mut url = Url::parse(&self.endpoint("/v1/files/download")).map_err(|e| {
            CoreError::AgentError {
                status: None,
                message: e.to_string(),
            }
        })?;
        url.query_pairs_mut().append_pair("path", remote_path);

        let resp = self
            .http
            .get(url)
            .send()
            .await
            .map_err(|e| CoreError::AgentError {
                status: None,
                message: e.to_string(),
            })?;
        let status = resp.status();
        if !status.is_success() {
            let text = resp.text().await.unwrap_or_default();
            return Err(CoreError::AgentError {
                status: Some(status.as_u16()),
                message: text,
            });
        }
        resp.bytes()
            .await
            .map(|b| b.to_vec())
            .map_err(|e| CoreError::AgentError {
                status: Some(status.as_u16()),
                message: e.to_string(),
            })
    }

    async fn capture_start(&self, req: &CaptureStartRequest) -> CoreResult<CaptureStartResponse> {
        let resp = self
            .http
            .post(self.endpoint("/v1/capture/start"))
            .json(req)
            .send()
            .await
            .map_err(|e| CoreError::AgentError {
                status: None,
                message: e.to_string(),
            })?;
        Self::decode_response(resp).await
    }

    async fn capture_stop(&self) -> CoreResult<CaptureStopResponse> {
        let resp = self
            .http
            .post(self.endpoint("/v1/capture/stop"))
            .json(&serde_json::json!({}))
            .send()
            .await
            .map_err(|e| CoreError::AgentError {
                status: None,
                message: e.to_string(),
            })?;
        Self::decode_response(resp).await
    }

    async fn package_catalog(&self) -> CoreResult<PackageCatalogResponse> {
        let resp = self
            .http
            .get(self.endpoint("/v1/packages/catalog"))
            .timeout(Duration::from_secs(15))
            .send()
            .await
            .map_err(|e| CoreError::AgentError {
                status: None,
                message: e.to_string(),
            })?;
        Self::decode_response(resp).await
    }

    async fn search_packages(&self, query: &str, limit: u16) -> CoreResult<PackageSearchResponse> {
        let clamped = limit.clamp(1, 50).to_string();
        let resp = self
            .http
            .get(self.endpoint("/v1/packages/search"))
            .query(&[("q", query), ("limit", clamped.as_str())])
            .timeout(Duration::from_secs(45))
            .send()
            .await
            .map_err(|e| CoreError::AgentError {
                status: None,
                message: e.to_string(),
            })?;
        Self::decode_response(resp).await
    }

    async fn install_packages(
        &self,
        req: &PackageInstallRequest,
    ) -> CoreResult<PackageInstallResponse> {
        let resp = self
            .http
            .post(self.endpoint("/v1/packages/install"))
            .timeout(Duration::from_secs(600))
            .json(req)
            .send()
            .await
            .map_err(|e| CoreError::AgentError {
                status: None,
                message: e.to_string(),
            })?;
        Self::decode_response(resp).await
    }

    async fn set_root_password(&self, password: &str) -> CoreResult<()> {
        let resp = self
            .http
            .post(self.endpoint("/v1/credentials/root"))
            .timeout(Duration::from_secs(15))
            .json(&serde_json::json!({ "password": password }))
            .send()
            .await
            .map_err(|e| CoreError::AgentError {
                status: None,
                message: e.to_string(),
            })?;
        let status = resp.status();
        if !status.is_success() {
            let text = resp.text().await.unwrap_or_default();
            return Err(CoreError::AgentError {
                status: Some(status.as_u16()),
                message: text,
            });
        }
        Ok(())
    }

    async fn setup_zsh_shell(&self) -> CoreResult<ShellSetupResponse> {
        let resp = self
            .http
            .post(self.endpoint("/v1/shell/setup-zsh"))
            .timeout(Duration::from_secs(180))
            .send()
            .await
            .map_err(|e| CoreError::AgentError {
                status: None,
                message: e.to_string(),
            })?;
        Self::decode_response(resp).await
    }

    fn pty_ws_url(&self, cols: u16, rows: u16) -> String {
        format!(
            "ws://127.0.0.1:{}/v1/pty?cols={cols}&rows={rows}&token={}",
            self.agent_port, self.token
        )
    }
}

fn normalize_upload_rel_path(remote_path: &str) -> CoreResult<String> {
    let normalized = remote_path.replace('\\', "/");
    let trimmed = normalized.trim();
    let rel_path = if let Some(rest) = trimmed.strip_prefix("/home/tinsley/") {
        rest
    } else if trimmed == "/home/tinsley" {
        ""
    } else {
        trimmed
    }
    .trim_start_matches('/');
    if rel_path.is_empty() {
        return Err(CoreError::ConfigError(format!(
            "invalid remote_path: {remote_path}"
        )));
    }
    Ok(rel_path.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    #[tokio::test]
    async fn agent_client_sends_bearer_token_and_decodes_healthz_and_exec() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let expected_token = "secret-bearer-token-1234";

        let server = tokio::spawn(async move {
            for _ in 0..3 {
                let (mut stream, _) = listener.accept().await.unwrap();
                let mut buf = vec![0u8; 4096];
                let n = stream.read(&mut buf).await.unwrap();
                let req = String::from_utf8_lossy(&buf[..n]);
                assert!(
                    req.contains("authorization: Bearer secret-bearer-token-1234")
                        || req.contains("Authorization: Bearer secret-bearer-token-1234")
                );

                let body = if req.starts_with("GET /v1/healthz") {
                    r#"{"ready":true,"uptime_sec":42,"cpu_percent":5.0,"memory":{"total_bytes":1610612736,"used_bytes":268435456,"percent":16.6},"disk":{"root_total_bytes":34359738368,"root_used_bytes":1073741824,"home_total_bytes":34359738368,"home_used_bytes":0},"network":{"interface":"eth0","rx_bytes":100,"tx_bytes":50},"desktop":{"mode":"none","status":"stopped","vnc_port":5901,"novnc_port":6080,"rdp_port":3389},"capture":{"active":false},"listening_ports":[]}"#
                } else if req.starts_with("POST /v1/files/upload?path=captures%2Ftest.pcapng") {
                    r#"{"path":"captures/test.pcapng","size":5}"#
                } else {
                    r#"{"exit_code":0,"stdout":"hello\n","stderr":"","timed_out":false}"#
                };
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                stream.write_all(resp.as_bytes()).await.unwrap();
            }
        });

        let client = AgentClient::new(port, expected_token).unwrap();
        assert_eq!(
            client.pty_ws_url(120, 32),
            format!("ws://127.0.0.1:{port}/v1/pty?cols=120&rows=32&token={expected_token}")
        );

        let hz = client.healthz().await.unwrap();
        assert!(hz.ready);
        assert_eq!(hz.uptime_sec, 42);

        let ex = client
            .exec(&ExecRequest {
                command: "echo hello".into(),
                cwd: None,
                timeout_sec: Some(10),
            })
            .await
            .unwrap();
        assert_eq!(ex.exit_code, 0);
        assert_eq!(ex.stdout, "hello\n");

        let up = client
            .upload_file("/home/tinsley/captures/test.pcapng", b"hello".to_vec())
            .await
            .unwrap();
        assert_eq!(up.path, "captures/test.pcapng");
        assert_eq!(up.size, 5);

        server.await.unwrap();
    }

    #[test]
    fn normalize_upload_rel_path_preserves_similar_prefixes() {
        assert_eq!(
            normalize_upload_rel_path("/home/tinsley/captures/a.pcapng").unwrap(),
            "captures/a.pcapng"
        );
        assert!(normalize_upload_rel_path("/home/tinsley").is_err());
        assert_eq!(
            normalize_upload_rel_path("/home/tinsley-vm-debian-1/foo.txt").unwrap(),
            "home/tinsley-vm-debian-1/foo.txt"
        );
    }
}
