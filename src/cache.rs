use crate::config::Config;
use crate::model::{OrgSnapshotMeta, Snapshot, WorkItem, SCHEMA_VERSION};
use std::collections::HashSet;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

pub fn default_cache_path() -> anyhow::Result<PathBuf> {
    let dirs = directories::ProjectDirs::from("", "", "relay")
        .ok_or_else(|| anyhow::anyhow!("could not determine cache directory"))?;
    Ok(dirs.cache_dir().join("snapshot.json"))
}

pub fn resolve_cache_path(config: &Config) -> anyhow::Result<PathBuf> {
    if let Some(path) = &config.cache_path {
        Ok(path.clone())
    } else {
        default_cache_path()
    }
}

pub fn clear_cache(path: &Path) -> anyhow::Result<bool> {
    match fs::remove_file(path) {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e.into()),
    }
}

fn org_key(host: &str, org: &str) -> (String, String) {
    (host.to_ascii_lowercase(), org.to_ascii_lowercase())
}

fn configured_org_keys(config: &Config) -> HashSet<(String, String)> {
    config
        .orgs
        .iter()
        .map(|o| org_key(&o.host, &o.name))
        .collect()
}

fn org_config_for_item<'a>(
    config: &'a Config,
    host: &str,
    org: &str,
) -> Option<&'a crate::config::OrgConfig> {
    let key = org_key(host, org);
    config
        .orgs
        .iter()
        .find(|o| org_key(&o.host, &o.name) == key)
}

pub fn load_cached_snapshot(path: &Path, config: &Config) -> Option<Snapshot> {
    let contents = fs::read_to_string(path).ok()?;
    let mut snapshot: Snapshot = serde_json::from_str(&contents).ok()?;
    if snapshot.schema_version != SCHEMA_VERSION {
        return None;
    }

    let allowed = configured_org_keys(config);
    snapshot
        .orgs
        .retain(|o| allowed.contains(&org_key(&o.host, &o.org)));
    snapshot.items.retain(|item| {
        if !allowed.contains(&org_key(&item.host, &item.org)) {
            return false;
        }
        org_config_for_item(config, &item.host, &item.org)
            .map(|org_cfg| org_cfg.matches_repo(&item.repo))
            .unwrap_or(false)
    });
    snapshot.warnings.clear();

    if snapshot.items.is_empty() && snapshot.orgs.is_empty() {
        None
    } else {
        Some(snapshot)
    }
}

fn read_existing_snapshot(path: &Path) -> Option<Snapshot> {
    let contents = fs::read_to_string(path).ok()?;
    let snapshot: Snapshot = serde_json::from_str(&contents).ok()?;
    if snapshot.schema_version != SCHEMA_VERSION {
        return None;
    }
    Some(snapshot)
}

fn merge_with_existing(incoming: &Snapshot, existing: Snapshot) -> Snapshot {
    let incoming_keys: HashSet<_> = incoming
        .orgs
        .iter()
        .map(|o| org_key(&o.host, &o.org))
        .collect();

    let preserved_orgs: Vec<OrgSnapshotMeta> = existing
        .orgs
        .into_iter()
        .filter(|o| !incoming_keys.contains(&org_key(&o.host, &o.org)))
        .collect();
    let preserved_items: Vec<WorkItem> = existing
        .items
        .into_iter()
        .filter(|i| !incoming_keys.contains(&org_key(&i.host, &i.org)))
        .collect();

    let mut orgs = preserved_orgs;
    orgs.extend(incoming.orgs.iter().cloned());
    let mut items = preserved_items;
    items.extend(incoming.items.iter().cloned());

    Snapshot {
        schema_version: SCHEMA_VERSION.to_string(),
        collected_at: incoming.collected_at,
        orgs,
        warnings: incoming.warnings.clone(),
        items,
    }
}

fn atomic_write(path: &Path, bytes: &[u8]) -> anyhow::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }

    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("snapshot.json");
    let temp_name = format!("{file_name}.tmp.{}", std::process::id());
    let temp_path = path.with_file_name(temp_name);

    {
        let mut file = fs::File::create(&temp_path)?;
        file.write_all(bytes)?;

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&temp_path, fs::Permissions::from_mode(0o600))?;
        }
    }

    match fs::rename(&temp_path, path) {
        Ok(()) => Ok(()),
        Err(_) => {
            if path.exists() {
                fs::remove_file(path)?;
            }
            fs::rename(&temp_path, path)?;
            Ok(())
        }
    }
}

pub fn save_snapshot_atomic(path: &Path, snapshot: &Snapshot) -> anyhow::Result<()> {
    if snapshot.orgs.is_empty() {
        return Ok(());
    }

    let to_write = if let Some(existing) = read_existing_snapshot(path) {
        merge_with_existing(snapshot, existing)
    } else {
        snapshot.clone()
    };

    let bytes = serde_json::to_vec(&to_write)?;
    atomic_write(path, &bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::OrgConfig;
    use crate::config::{SortOrder, ThemeConfig, WebConfig};
    use crate::model::{
        Assessment, Capabilities, ItemKind, OrgSnapshotMeta, Turn, TurnConfidence, TurnOwner,
    };
    use chrono::{TimeZone, Utc};

    fn unique_cache_path(label: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "relay-cache-test-{}-{}-{}.json",
            label,
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ))
    }

    fn test_config(orgs: Vec<OrgConfig>) -> Config {
        Config {
            refresh_interval_secs: 120,
            show_detail_pane: true,
            default_sort: SortOrder::Updated,
            hide_merge_queue: false,
            hide_created_only_issues: false,
            max_age_days: None,
            theme: ThemeConfig::default(),
            cache_enabled: true,
            cache_path: None,
            web: WebConfig::default(),
            orgs,
        }
    }

    fn sample_item(node_id: &str, host: &str, org: &str, repo: &str) -> WorkItem {
        let ts = Utc.with_ymd_and_hms(2024, 6, 1, 12, 0, 0).unwrap();
        WorkItem {
            node_id: node_id.into(),
            kind: ItemKind::PullRequest,
            host: host.into(),
            org: org.into(),
            repo: repo.into(),
            repo_short: repo.split('/').nth(1).unwrap_or("proj").into(),
            is_private: false,
            number: 1,
            title: format!("title {node_id}"),
            url: format!("https://{host}/{repo}/pull/1"),
            author: None,
            created_at: ts,
            updated_at: ts,
            reasons: vec![],
            issue: None,
            pr: None,
            assessment: Assessment {
                turn: Turn {
                    owner: TurnOwner::Me,
                    action: String::new(),
                    confidence: TurnConfidence::High,
                    rule_ids: vec![],
                    explanation: String::new(),
                },
                blockers: vec![],
                blockers_completeness: crate::model::BlockersCompleteness::Complete,
            },
        }
    }

    fn org_meta(host: &str, org: &str) -> OrgSnapshotMeta {
        OrgSnapshotMeta {
            host: host.into(),
            org: org.into(),
            viewer_login: None,
            viewer_teams: vec![],
            capabilities: Capabilities::default(),
        }
    }

    fn snapshot_for_org(host: &str, org: &str, items: Vec<WorkItem>) -> Snapshot {
        let collected_at = Utc.with_ymd_and_hms(2024, 6, 1, 12, 0, 0).unwrap();
        Snapshot {
            schema_version: SCHEMA_VERSION.into(),
            collected_at,
            orgs: vec![org_meta(host, org)],
            warnings: vec!["stale warning".into()],
            items,
        }
    }

    #[test]
    fn save_load_round_trip_preserves_items_and_timestamps() {
        let path = unique_cache_path("roundtrip");
        let config = test_config(vec![OrgConfig {
            name: "acme".into(),
            host: "github.com".into(),
            verify_repo: None,
            include_repos: vec![],
            exclude_repos: vec![],
        }]);
        let item = sample_item("n1", "github.com", "acme", "acme/api");
        let snap = snapshot_for_org("github.com", "acme", vec![item.clone()]);

        save_snapshot_atomic(&path, &snap).unwrap();
        let loaded = load_cached_snapshot(&path, &config).expect("cache loads");
        assert_eq!(loaded.collected_at, snap.collected_at);
        assert_eq!(loaded.items.len(), 1);
        assert_eq!(loaded.items[0].node_id, item.node_id);
        assert_eq!(loaded.items[0].updated_at, item.updated_at);
        assert!(loaded.warnings.is_empty());
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn load_filters_configured_orgs_and_exclude_repos() {
        let path = unique_cache_path("filter");
        let config = test_config(vec![OrgConfig {
            name: "acme".into(),
            host: "github.com".into(),
            verify_repo: None,
            include_repos: vec![],
            exclude_repos: vec!["acme/archived".into()],
        }]);
        let kept = sample_item("keep", "github.com", "acme", "acme/api");
        let mut excluded = sample_item("drop", "github.com", "acme", "acme/archived");
        excluded.repo_short = "archived".into();
        let other_org = sample_item("other", "github.com", "other", "other/x");
        let snap = Snapshot {
            schema_version: SCHEMA_VERSION.into(),
            collected_at: Utc::now(),
            orgs: vec![
                org_meta("github.com", "acme"),
                org_meta("github.com", "other"),
            ],
            warnings: vec![],
            items: vec![kept.clone(), excluded, other_org],
        };
        fs::write(&path, serde_json::to_string(&snap).unwrap()).unwrap();

        let loaded = load_cached_snapshot(&path, &config).expect("partial load");
        assert_eq!(loaded.orgs.len(), 1);
        assert_eq!(loaded.orgs[0].org, "acme");
        assert_eq!(loaded.items.len(), 1);
        assert_eq!(loaded.items[0].node_id, kept.node_id);
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn load_filters_cached_items_to_include_repos() {
        let path = unique_cache_path("include");
        let config = test_config(vec![OrgConfig {
            name: "acme".into(),
            host: "github.com".into(),
            verify_repo: None,
            include_repos: vec!["api".into(), "acme/web".into()],
            exclude_repos: vec![],
        }]);
        let kept = sample_item("keep", "github.com", "acme", "acme/api");
        let other = sample_item("drop", "github.com", "acme", "acme/other");
        let snap = snapshot_for_org("github.com", "acme", vec![kept.clone(), other]);
        fs::write(&path, serde_json::to_string(&snap).unwrap()).unwrap();

        let loaded = load_cached_snapshot(&path, &config).expect("partial load");
        assert_eq!(loaded.items.len(), 1);
        assert_eq!(loaded.items[0].node_id, kept.node_id);
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn save_merges_orgs_and_replaces_same_org_items() {
        let path = unique_cache_path("merge");
        let config = test_config(vec![
            OrgConfig {
                name: "org-a".into(),
                host: "github.com".into(),
                verify_repo: None,
                include_repos: vec![],
                exclude_repos: vec![],
            },
            OrgConfig {
                name: "org-b".into(),
                host: "github.com".into(),
                verify_repo: None,
                include_repos: vec![],
                exclude_repos: vec![],
            },
        ]);

        let a_old = sample_item("a-old", "github.com", "org-a", "org-a/old");
        save_snapshot_atomic(&path, &snapshot_for_org("github.com", "org-a", vec![a_old])).unwrap();

        let b_item = sample_item("b-1", "github.com", "org-b", "org-b/proj");
        save_snapshot_atomic(
            &path,
            &snapshot_for_org("github.com", "org-b", vec![b_item.clone()]),
        )
        .unwrap();

        let loaded = load_cached_snapshot(&path, &config).expect("merged cache");
        assert_eq!(loaded.items.len(), 2);
        assert!(loaded.items.iter().any(|i| i.node_id == "a-old"));
        assert!(loaded.items.iter().any(|i| i.node_id == "b-1"));

        let a_new = sample_item("a-new", "github.com", "org-a", "org-a/new");
        save_snapshot_atomic(
            &path,
            &snapshot_for_org("github.com", "org-a", vec![a_new.clone()]),
        )
        .unwrap();

        let loaded = load_cached_snapshot(&path, &config).expect("after org-a refresh");
        assert_eq!(loaded.items.len(), 2);
        assert!(!loaded.items.iter().any(|i| i.node_id == "a-old"));
        assert!(loaded.items.iter().any(|i| i.node_id == "a-new"));
        assert!(loaded.items.iter().any(|i| i.node_id == "b-1"));
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn corrupt_or_wrong_schema_returns_none() {
        let path = unique_cache_path("bad");
        let config = test_config(vec![OrgConfig {
            name: "acme".into(),
            host: "github.com".into(),
            verify_repo: None,
            include_repos: vec![],
            exclude_repos: vec![],
        }]);

        fs::write(&path, "{ not json").unwrap();
        assert!(load_cached_snapshot(&path, &config).is_none());

        let bad_schema = Snapshot {
            schema_version: "0.0".into(),
            collected_at: Utc::now(),
            orgs: vec![org_meta("github.com", "acme")],
            warnings: vec![],
            items: vec![sample_item("x", "github.com", "acme", "acme/x")],
        };
        fs::write(&path, serde_json::to_string(&bad_schema).unwrap()).unwrap();
        assert!(load_cached_snapshot(&path, &config).is_none());

        let _ = fs::remove_file(&path);
    }

    #[test]
    fn empty_orgs_does_not_overwrite_existing_cache() {
        let path = unique_cache_path("no-clobber");
        let config = test_config(vec![OrgConfig {
            name: "acme".into(),
            host: "github.com".into(),
            verify_repo: None,
            include_repos: vec![],
            exclude_repos: vec![],
        }]);
        let item = sample_item("keep", "github.com", "acme", "acme/api");
        save_snapshot_atomic(&path, &snapshot_for_org("github.com", "acme", vec![item])).unwrap();

        let empty = Snapshot {
            schema_version: SCHEMA_VERSION.into(),
            collected_at: Utc::now(),
            orgs: vec![],
            warnings: vec!["failed".into()],
            items: vec![],
        };
        save_snapshot_atomic(&path, &empty).unwrap();

        let loaded = load_cached_snapshot(&path, &config).expect("original cache intact");
        assert_eq!(loaded.items.len(), 1);
        assert_eq!(loaded.items[0].node_id, "keep");
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn clear_cache_reports_removed_or_missing() {
        let path = unique_cache_path("clear");
        assert!(!clear_cache(&path).unwrap());
        fs::write(&path, "{}").unwrap();
        assert!(clear_cache(&path).unwrap());
        assert!(!clear_cache(&path).unwrap());
    }
}
