pub mod collector;
pub mod queries;

use anyhow::{anyhow, Context};
use async_trait::async_trait;
use serde_json::Value;
use std::collections::HashMap;
use std::process::Stdio;
use tokio::process::Command;

use crate::config::Config;
use crate::model::Snapshot;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RestResponse {
    pub status: u16,
    pub headers: HashMap<String, String>,
    pub body: String,
}

/// Parse raw output from `gh api --include` (HTTP status line, headers, body).
pub fn parse_rest_include_output(raw: &str) -> anyhow::Result<RestResponse> {
    let (header_block, body) = if let Some(idx) = raw.find("\r\n\r\n") {
        (&raw[..idx], raw[idx + 4..].to_string())
    } else if let Some(idx) = raw.find("\n\n") {
        (&raw[..idx], raw[idx + 2..].to_string())
    } else {
        anyhow::bail!("response missing header/body separator");
    };

    let mut lines = header_block.lines();
    let status_line = lines.next().ok_or_else(|| anyhow!("empty HTTP response"))?;

    let status = parse_http_status_line(status_line)?;

    let mut headers = HashMap::new();
    for line in lines {
        if let Some((name, value)) = line.split_once(':') {
            headers.insert(name.trim().to_lowercase(), value.trim().to_string());
        }
    }

    Ok(RestResponse {
        status,
        headers,
        body,
    })
}

fn parse_http_status_line(line: &str) -> anyhow::Result<u16> {
    let parts: Vec<&str> = line.split_whitespace().collect();
    if parts.len() < 2 {
        anyhow::bail!("invalid HTTP status line: {line}");
    }
    parts[1]
        .parse::<u16>()
        .with_context(|| format!("invalid HTTP status code in line: {line}"))
}

#[async_trait]
pub trait GhClient: Send + Sync {
    async fn check_auth(&self, host: &str) -> anyhow::Result<()>;
    async fn graphql(&self, host: &str, query: &str, variables: Value) -> anyhow::Result<Value>;
    async fn rest_get(&self, host: &str, endpoint: &str) -> anyhow::Result<RestResponse>;
}

pub struct SubprocessGhClient;

#[async_trait]
impl GhClient for SubprocessGhClient {
    async fn check_auth(&self, host: &str) -> anyhow::Result<()> {
        let output = Command::new("gh")
            .args(["auth", "status", "--hostname", host])
            .output()
            .await
            .context("failed to run `gh auth status`")?;

        if output.status.success() {
            Ok(())
        } else {
            let stderr = String::from_utf8_lossy(&output.stderr);
            Err(anyhow!("gh auth status failed for host {host}: {stderr}"))
        }
    }

    async fn graphql(&self, host: &str, query: &str, variables: Value) -> anyhow::Result<Value> {
        let input = serde_json::json!({
            "query": query,
            "variables": variables,
        });
        let input_bytes = serde_json::to_vec(&input)?;
        let host_owned = host.to_string();

        let parsed =
            tokio::task::spawn_blocking(move || run_graphql_subprocess(&host_owned, &input_bytes))
                .await
                .context("graphql subprocess task failed")??;

        Ok(parsed)
    }

    async fn rest_get(&self, host: &str, endpoint: &str) -> anyhow::Result<RestResponse> {
        let output = Command::new("gh")
            .args(["api", "--hostname", host, "--include", endpoint])
            .output()
            .await
            .with_context(|| format!("failed to run `gh api --include {endpoint}`"))?;

        let raw = String::from_utf8_lossy(&output.stdout);
        if raw.trim().is_empty() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            let hint = auth_hint_from_stderr(&stderr);
            return Err(anyhow!(
                "empty REST response for {endpoint} on {host}{hint}: {stderr}"
            ));
        }

        parse_rest_include_output(&raw)
    }
}

fn run_graphql_subprocess(host: &str, input_bytes: &[u8]) -> anyhow::Result<Value> {
    use std::io::Write;
    use std::process::Command as StdCommand;

    let mut child = StdCommand::new("gh")
        .args(["api", "--hostname", host, "graphql", "--input", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .context("failed to spawn `gh api graphql`")?;

    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(input_bytes)
            .context("writing graphql input to gh stdin")?;
    }

    let output = child
        .wait_with_output()
        .context("waiting for `gh api graphql`")?;

    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);

    let parsed: Value = if stdout.trim().is_empty() {
        if output.status.success() {
            serde_json::json!({})
        } else {
            return Err(anyhow!("graphql request failed for {host}: {stderr}"));
        }
    } else {
        serde_json::from_str(stdout.trim())
            .with_context(|| format!("invalid JSON from graphql: {stdout}"))?
    };

    if parsed.get("data").is_some() {
        return Ok(parsed);
    }

    if !output.status.success() {
        let hint = auth_hint_from_stderr(&stderr);
        return Err(anyhow!("graphql request failed for {host}{hint}: {stderr}"));
    }

    Ok(parsed)
}

fn auth_hint_from_stderr(stderr: &str) -> String {
    if stderr.contains("X-GitHub-SSO") || stderr.to_lowercase().contains("sso") {
        " (SAML SSO authorization may be required)".to_string()
    } else {
        String::new()
    }
}

pub async fn collect_snapshot(config: &Config) -> anyhow::Result<Snapshot> {
    let client = SubprocessGhClient;
    collector::collect_all(&client, config).await
}

pub async fn collect_snapshot_with_session(
    config: &Config,
    session: &mut collector::CollectorSession,
    previous_items: Option<&[crate::model::WorkItem]>,
) -> anyhow::Result<Snapshot> {
    let client = SubprocessGhClient;
    collector::collect_all_with_session(&client, config, session, previous_items).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_rest_http11_crlf() {
        let raw = "HTTP/1.1 403 Forbidden\r\nX-GitHub-SSO: required\r\nContent-Type: application/json\r\n\r\n{\"message\":\"SSO\"}";
        let resp = parse_rest_include_output(raw).unwrap();
        assert_eq!(resp.status, 403);
        assert_eq!(
            resp.headers.get("x-github-sso").map(String::as_str),
            Some("required")
        );
        assert!(resp.body.contains("SSO"));
    }

    #[test]
    fn parse_rest_http2_lf() {
        let raw = "HTTP/2 200\ncontent-type: application/json\n\n{\"private\":true}";
        let resp = parse_rest_include_output(raw).unwrap();
        assert_eq!(resp.status, 200);
        assert_eq!(
            resp.headers.get("content-type").map(String::as_str),
            Some("application/json")
        );
        assert_eq!(resp.body, "{\"private\":true}");
    }
}
