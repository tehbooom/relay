use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum SortOrder {
    Turn,
    #[default]
    Updated,
    Org,
    Repo,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "kebab-case")]
pub enum ThemePreset {
    #[default]
    Terminal,
    Catppuccin,
    TokyoNight,
    Gruvbox,
    Nord,
    Dracula,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
pub struct ThemeConfig {
    #[serde(default)]
    pub preset: ThemePreset,
    #[serde(default)]
    pub border: Option<String>,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub header: Option<String>,
    #[serde(default)]
    pub text: Option<String>,
    #[serde(default)]
    pub selection_bg: Option<String>,
    #[serde(default)]
    pub selection_fg: Option<String>,
    #[serde(default)]
    pub pr: Option<String>,
    #[serde(default)]
    pub pr_draft: Option<String>,
    #[serde(default)]
    pub issue: Option<String>,
    #[serde(default)]
    pub good: Option<String>,
    #[serde(default)]
    pub warning: Option<String>,
    #[serde(default)]
    pub danger: Option<String>,
    #[serde(default)]
    pub info: Option<String>,
    #[serde(default)]
    pub muted: Option<String>,
    #[serde(default)]
    pub my_turn: Option<String>,
    #[serde(default)]
    pub detail_label: Option<String>,
    #[serde(default)]
    pub help_key: Option<String>,
    #[serde(default)]
    pub help_text: Option<String>,
}

fn default_refresh_interval_secs() -> u64 {
    120
}

fn default_show_detail_pane() -> bool {
    true
}

fn default_cache_enabled() -> bool {
    true
}

fn default_host() -> String {
    "github.com".to_string()
}

fn default_web_bind() -> String {
    "127.0.0.1".to_string()
}

fn default_web_port() -> u16 {
    7878
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct WebConfig {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default = "default_web_bind")]
    pub bind: String,
    #[serde(default = "default_web_port")]
    pub port: u16,
    #[serde(default)]
    pub open_browser: bool,
}

impl Default for WebConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            bind: default_web_bind(),
            port: default_web_port(),
            open_browser: false,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct OrgConfig {
    pub name: String,
    #[serde(default = "default_host")]
    pub host: String,
    #[serde(default)]
    pub verify_repo: Option<String>,
    #[serde(default)]
    pub include_repos: Vec<String>,
    #[serde(default)]
    pub exclude_repos: Vec<String>,
}

impl OrgConfig {
    pub fn normalized_include_repos(&self) -> Vec<String> {
        self.include_repos
            .iter()
            .map(|entry| {
                if entry.contains('/') {
                    entry.clone()
                } else {
                    format!("{}/{}", self.name, entry)
                }
            })
            .collect()
    }

    pub fn matches_repo(&self, repo_full: &str) -> bool {
        let repo_lower = repo_full.to_ascii_lowercase();
        let short = repo_full
            .rsplit('/')
            .next()
            .unwrap_or(repo_full)
            .to_ascii_lowercase();

        let entry_matches = |entry: &str| -> bool {
            let entry_lower = entry.to_ascii_lowercase();
            if entry_lower == repo_lower || entry_lower == short {
                return true;
            }
            if !entry.contains('/') {
                let normalized = format!("{}/{}", self.name.to_ascii_lowercase(), entry_lower);
                return normalized == repo_lower;
            }
            false
        };

        if !self.include_repos.is_empty() && !self.include_repos.iter().any(|e| entry_matches(e)) {
            return false;
        }

        !self.exclude_repos.iter().any(|ex| {
            let ex_lower = ex.to_ascii_lowercase();
            let ex_short = ex
                .rsplit('/')
                .next()
                .unwrap_or(ex.as_str())
                .to_ascii_lowercase();
            ex_lower == repo_lower
                || ex_lower == short
                || ex_short == repo_lower
                || ex_short == short
        })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Config {
    #[serde(default = "default_refresh_interval_secs")]
    pub refresh_interval_secs: u64,
    #[serde(default = "default_show_detail_pane")]
    pub show_detail_pane: bool,
    #[serde(default)]
    pub default_sort: SortOrder,
    #[serde(default)]
    pub hide_merge_queue: bool,
    #[serde(default)]
    pub hide_created_only_issues: bool,
    #[serde(default)]
    pub max_age_days: Option<u64>,
    #[serde(default)]
    pub theme: ThemeConfig,
    #[serde(default = "default_cache_enabled")]
    pub cache_enabled: bool,
    #[serde(default)]
    pub cache_path: Option<PathBuf>,
    #[serde(default)]
    pub orgs: Vec<OrgConfig>,
    #[serde(default)]
    pub web: WebConfig,
}

impl Config {
    pub fn validate(&self) -> anyhow::Result<()> {
        if self.orgs.is_empty() {
            anyhow::bail!("at least one organization is required");
        }
        for org in &self.orgs {
            let name = org.name.trim();
            if name.is_empty() {
                anyhow::bail!("organization name must not be empty");
            }
            let host = org.host.trim();
            if host.is_empty() {
                anyhow::bail!("organization host must not be empty for org {:?}", org.name);
            }
        }
        crate::theme::ResolvedTheme::from_config(&self.theme)?;
        if self.web.enabled {
            if self.web.bind.trim().is_empty() {
                anyhow::bail!("web.bind must not be empty when web is enabled");
            }
            if self.web.port == 0 {
                anyhow::bail!("web.port must be greater than 0 when web is enabled");
            }
        }
        Ok(())
    }
}

pub fn default_config_path() -> anyhow::Result<PathBuf> {
    let dirs = directories::ProjectDirs::from("", "", "relay")
        .ok_or_else(|| anyhow::anyhow!("could not determine config directory"))?;
    Ok(dirs.config_dir().join("config.toml"))
}

pub fn starter_config_toml() -> &'static str {
    r##"# Relay configuration — cross-org GitHub PR/issue aggregator
#
# Uncomment any option below to override its default. All values shown are the built-in defaults.

# refresh_interval_secs = 120
# show_detail_pane = true
# default_sort = "updated"           # updated | turn | org | repo
# hide_merge_queue = false
# hide_created_only_issues = false
# max_age_days = 30                  # unset or 0 = no limit
# cache_enabled = true
# cache_path = "/path/to/snapshot.json"  # unset = OS default cache dir

# Theme — optional [theme] table; defaults match the "terminal" preset (inherit your terminal palette).
# Colors: named ANSI (e.g. cyan), hex (#RRGGBB), or 256-color index (ansi:<0-255>).
# Capture colors from your terminal: relay --import-terminal-colors
#
# [theme]
# preset = "terminal"                # terminal | catppuccin | tokyo-night | gruvbox | nord | dracula
# border = "dark_gray"
# title = "cyan"
# header = "white"
# text = "reset"
# selection_bg = "dark_gray"
# selection_fg = "reset"
# pr = "cyan"
# pr_draft = "gray"
# issue = "magenta"
# good = "green"
# warning = "yellow"
# danger = "red"
# info = "blue"
# muted = "dark_gray"
# my_turn = "light_green"
# detail_label = "cyan"
# help_key = "yellow"
# help_text = "gray"

# Local pure HTML/CSS web dashboard (optional; disabled by default)
# [web]
# enabled = false
# bind = "127.0.0.1"
# port = 7878
# open_browser = false

[[orgs]]
name = "acme-corp"
# host = "github.com"
# verify_repo = "acme-corp/private-smoke-test"
# include_repos = ["api", "web"]  # optional: only track specific repos in this org
# exclude_repos = ["acme-corp/archived-repo"]

[[orgs]]
name = "other-org"
# host = "github.com"
"##
}

pub fn load_config(path: Option<&Path>) -> anyhow::Result<Config> {
    let config_path = if let Some(p) = path {
        p.to_path_buf()
    } else if let Ok(env_path) = std::env::var("RELAY_CONFIG") {
        PathBuf::from(env_path)
    } else {
        default_config_path()?
    };

    let contents = fs::read_to_string(&config_path)
        .map_err(|e| anyhow::anyhow!("failed to read config at {}: {e}", config_path.display()))?;

    let mut config: Config = toml::from_str(&contents)
        .map_err(|e| anyhow::anyhow!("failed to parse config at {}: {e}", config_path.display()))?;

    for org in &mut config.orgs {
        org.name = org.name.trim().to_string();
        org.host = org.host.trim().to_string();
        org.include_repos = org
            .include_repos
            .iter()
            .map(|r| r.trim().to_string())
            .filter(|r| !r.is_empty())
            .collect();
        org.exclude_repos = org
            .exclude_repos
            .iter()
            .map(|r| r.trim().to_string())
            .filter(|r| !r.is_empty())
            .collect();
        if let Some(ref mut repo) = org.verify_repo {
            *repo = repo.trim().to_string();
            if repo.is_empty() {
                org.verify_repo = None;
            }
        }
    }

    if config.max_age_days == Some(0) {
        config.max_age_days = None;
    }

    if let Some(ref p) = config.cache_path {
        if p.as_os_str().is_empty() {
            config.cache_path = None;
        }
    }

    config.web.bind = config.web.bind.trim().to_string();
    if config.web.bind.is_empty() {
        config.web.bind = default_web_bind();
    }

    config.validate()?;
    Ok(config)
}

pub fn write_starter_config(path: Option<&Path>, force: bool) -> anyhow::Result<PathBuf> {
    let config_path = match path {
        Some(p) => p.to_path_buf(),
        None => default_config_path()?,
    };

    if config_path.exists() && !force {
        anyhow::bail!(
            "config already exists at {}; use --force to overwrite",
            config_path.display()
        );
    }

    if let Some(parent) = config_path.parent() {
        fs::create_dir_all(parent)?;
    }

    fs::write(&config_path, starter_config_toml())?;
    Ok(config_path)
}

pub fn from_cli_orgs(orgs: Vec<String>, host: Option<String>) -> Config {
    let host = host.unwrap_or_else(default_host);
    Config {
        refresh_interval_secs: default_refresh_interval_secs(),
        show_detail_pane: default_show_detail_pane(),
        default_sort: SortOrder::default(),
        hide_merge_queue: false,
        hide_created_only_issues: false,
        max_age_days: None,
        theme: ThemeConfig::default(),
        cache_enabled: true,
        cache_path: None,
        web: WebConfig::default(),
        orgs: orgs
            .into_iter()
            .map(|name| OrgConfig {
                name: name.trim().to_string(),
                host: host.clone(),
                verify_repo: None,
                include_repos: Vec::new(),
                exclude_repos: Vec::new(),
            })
            .collect(),
    }
}

pub fn from_cli_targets(
    orgs: Vec<String>,
    repos: Vec<String>,
    host: Option<String>,
) -> anyhow::Result<Config> {
    use std::collections::{HashMap, HashSet};

    let host = host.unwrap_or_else(default_host);

    let mut full_org_keys: HashSet<String> = HashSet::new();
    let mut result_orgs: Vec<OrgConfig> = Vec::new();

    for name in orgs {
        let name = name.trim().to_string();
        if name.is_empty() {
            continue;
        }
        full_org_keys.insert(name.to_ascii_lowercase());
        result_orgs.push(OrgConfig {
            name,
            host: host.clone(),
            verify_repo: None,
            include_repos: vec![],
            exclude_repos: vec![],
        });
    }

    let mut repo_group_by_owner: HashMap<String, usize> = HashMap::new();

    for repo in repos {
        let repo = repo.trim();
        let Some((owner, repo_name)) = repo.split_once('/') else {
            anyhow::bail!("--repo must be in owner/repo format: {repo}");
        };
        let owner = owner.trim();
        let repo_name = repo_name.trim();
        if owner.is_empty() || repo_name.is_empty() {
            anyhow::bail!("--repo must be in owner/repo format: {repo}");
        }

        let owner_key = owner.to_ascii_lowercase();
        if full_org_keys.contains(&owner_key) {
            continue;
        }

        let full_repo = format!("{owner}/{repo_name}");
        if let Some(&idx) = repo_group_by_owner.get(&owner_key) {
            result_orgs[idx].include_repos.push(full_repo);
        } else {
            let idx = result_orgs.len();
            repo_group_by_owner.insert(owner_key, idx);
            result_orgs.push(OrgConfig {
                name: owner.to_string(),
                host: host.clone(),
                verify_repo: None,
                include_repos: vec![full_repo],
                exclude_repos: vec![],
            });
        }
    }

    Ok(Config {
        refresh_interval_secs: default_refresh_interval_secs(),
        show_detail_pane: default_show_detail_pane(),
        default_sort: SortOrder::default(),
        hide_merge_queue: false,
        hide_created_only_issues: false,
        max_age_days: None,
        theme: ThemeConfig::default(),
        cache_enabled: true,
        cache_path: None,
        web: WebConfig::default(),
        orgs: result_orgs,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn starter_config_toml_round_trip() {
        let config: Config = toml::from_str(starter_config_toml()).expect("starter TOML parses");
        assert_eq!(config.refresh_interval_secs, 120);
        assert!(config.show_detail_pane);
        assert_eq!(config.default_sort, SortOrder::Updated);
        assert!(!config.hide_merge_queue);
        assert!(!config.hide_created_only_issues);
        assert_eq!(config.max_age_days, None);
        assert_eq!(config.theme.preset, ThemePreset::Terminal);
        assert_eq!(config.orgs.len(), 2);
        assert_eq!(config.orgs[0].name, "acme-corp");
        assert_eq!(config.orgs[0].host, "github.com");
        assert_eq!(config.orgs[1].name, "other-org");
        assert_eq!(config.orgs[1].host, "github.com");
        config.validate().expect("starter config validates");
    }

    #[test]
    fn starter_config_toml_documents_commented_defaults() {
        let starter = starter_config_toml();

        let global_defaults = [
            "# refresh_interval_secs = 120",
            "# show_detail_pane = true",
            r#"# default_sort = "updated""#,
            "# hide_merge_queue = false",
            "# hide_created_only_issues = false",
            "# max_age_days = 30",
            "# cache_enabled = true",
            r#"# cache_path = "/path/to/snapshot.json"  # unset = OS default cache dir"#,
        ];
        for line in global_defaults {
            assert!(
                starter.contains(line),
                "starter config missing commented default: {line}"
            );
        }

        assert!(starter.contains("# [theme]"));
        assert!(starter.contains(r#"# preset = "terminal""#));
        assert!(starter.contains("relay --import-terminal-colors"));

        let theme_slots = [
            r#"# border = "dark_gray""#,
            r#"# title = "cyan""#,
            r#"# header = "white""#,
            r#"# text = "reset""#,
            r#"# selection_bg = "dark_gray""#,
            r#"# selection_fg = "reset""#,
            r#"# pr = "cyan""#,
            r#"# pr_draft = "gray""#,
            r#"# issue = "magenta""#,
            r#"# good = "green""#,
            r#"# warning = "yellow""#,
            r#"# danger = "red""#,
            r#"# info = "blue""#,
            r#"# muted = "dark_gray""#,
            r#"# my_turn = "light_green""#,
            r#"# detail_label = "cyan""#,
            r#"# help_key = "yellow""#,
            r#"# help_text = "gray""#,
        ];
        assert_eq!(theme_slots.len(), 18);
        for line in theme_slots {
            assert!(
                starter.contains(line),
                "starter config missing commented theme slot: {line}"
            );
        }

        let uncommented = starter
            .lines()
            .filter_map(|line| {
                let trimmed = line.trim_start();
                if let Some(rest) = trimmed.strip_prefix("# ") {
                    if rest.starts_with('[') || rest.contains('=') {
                        Some(rest.to_string())
                    } else {
                        None
                    }
                } else if !trimmed.starts_with('#') {
                    Some(line.to_string())
                } else {
                    None
                }
            })
            .collect::<Vec<_>>()
            .join("\n");

        let config: Config = toml::from_str(&uncommented).expect("uncommented starter TOML parses");
        assert_eq!(config.refresh_interval_secs, 120);
        assert!(config.show_detail_pane);
        assert_eq!(config.default_sort, SortOrder::Updated);
        assert_eq!(config.theme.preset, ThemePreset::Terminal);
        assert_eq!(config.theme.border.as_deref(), Some("dark_gray"));
        assert_eq!(config.theme.title.as_deref(), Some("cyan"));
        assert_eq!(config.theme.help_text.as_deref(), Some("gray"));
        assert_eq!(config.max_age_days, Some(30));
        config
            .validate()
            .expect("uncommented starter config validates");
    }

    #[test]
    fn parse_multi_org_with_defaults() {
        let toml_str = r#"
refresh_interval_secs = 60
show_detail_pane = false
default_sort = "updated"

[[orgs]]
name = "foo"

[[orgs]]
name = "bar"
"#;
        let config: Config = toml::from_str(toml_str).unwrap();
        assert_eq!(config.refresh_interval_secs, 60);
        assert!(!config.show_detail_pane);
        assert_eq!(config.default_sort, SortOrder::Updated);
        assert_eq!(config.orgs.len(), 2);
        assert_eq!(config.orgs[0].host, "github.com");
        config.validate().unwrap();
    }

    #[test]
    fn parse_custom_host_and_exclude_repos() {
        let toml_str = r#"
[[orgs]]
name = "enterprise"
host = "github.example.com"
verify_repo = "enterprise/smoke"
exclude_repos = ["enterprise/legacy"]
"#;
        let config: Config = toml::from_str(toml_str).unwrap();
        assert_eq!(config.orgs[0].host, "github.example.com");
        assert_eq!(
            config.orgs[0].verify_repo.as_deref(),
            Some("enterprise/smoke")
        );
        assert_eq!(config.orgs[0].exclude_repos, vec!["enterprise/legacy"]);
        config.validate().unwrap();
    }

    #[test]
    fn validate_fails_empty_org_list() {
        let config = Config {
            refresh_interval_secs: 120,
            show_detail_pane: true,
            default_sort: SortOrder::Turn,
            hide_merge_queue: false,
            hide_created_only_issues: false,
            max_age_days: None,
            theme: ThemeConfig::default(),
            cache_enabled: true,
            cache_path: None,
            web: WebConfig::default(),
            orgs: vec![],
        };
        let err = config.validate().unwrap_err();
        assert!(err.to_string().contains("at least one organization"));
    }

    #[test]
    fn validate_fails_blank_org_name() {
        let config = Config {
            refresh_interval_secs: 120,
            show_detail_pane: true,
            default_sort: SortOrder::Turn,
            hide_merge_queue: false,
            hide_created_only_issues: false,
            max_age_days: None,
            theme: ThemeConfig::default(),
            cache_enabled: true,
            cache_path: None,
            web: WebConfig::default(),
            orgs: vec![OrgConfig {
                name: "   ".to_string(),
                host: "github.com".to_string(),
                verify_repo: None,
                include_repos: vec![],
                exclude_repos: vec![],
            }],
        };
        let err = config.validate().unwrap_err();
        assert!(err.to_string().contains("organization name"));
    }

    #[test]
    fn default_values_when_omitted() {
        let toml_str = r#"
[[orgs]]
name = "solo"
"#;
        let config: Config = toml::from_str(toml_str).unwrap();
        assert_eq!(config.refresh_interval_secs, 120);
        assert!(config.show_detail_pane);
        assert_eq!(config.default_sort, SortOrder::Updated);
        assert!(!config.hide_merge_queue);
        assert_eq!(config.theme.preset, ThemePreset::Terminal);
    }

    #[test]
    fn parse_theme_section_with_preset_and_overrides() {
        let toml_str = r##"
[[orgs]]
name = "solo"

[theme]
preset = "dracula"
good = "#50fa7b"
danger = "light_red"
title = "ansi:117"
"##;
        let config: Config = toml::from_str(toml_str).unwrap();
        assert_eq!(config.theme.preset, ThemePreset::Dracula);
        assert_eq!(config.theme.good.as_deref(), Some("#50fa7b"));
        assert_eq!(config.theme.danger.as_deref(), Some("light_red"));
        assert_eq!(config.theme.title.as_deref(), Some("ansi:117"));
        config.validate().unwrap();
    }

    #[test]
    fn validate_rejects_invalid_theme_color() {
        let toml_str = r#"
[[orgs]]
name = "solo"

[theme]
text = "not-a-color"
"#;
        let config: Config = toml::from_str(toml_str).unwrap();
        let err = config.validate().unwrap_err();
        assert!(err.to_string().contains("not-a-color") || err.to_string().contains("color"));
    }

    #[test]
    fn hide_created_only_issues_defaults_false() {
        let toml_str = r#"
[[orgs]]
name = "solo"
"#;
        let config: Config = toml::from_str(toml_str).unwrap();
        assert!(!config.hide_created_only_issues);

        let toml_str = r#"
hide_created_only_issues = true

[[orgs]]
name = "solo"
"#;
        let config: Config = toml::from_str(toml_str).unwrap();
        assert!(config.hide_created_only_issues);
    }

    #[test]
    fn max_age_days_parse_and_defaults() {
        let toml_str = r#"
[[orgs]]
name = "solo"
"#;
        let config: Config = toml::from_str(toml_str).unwrap();
        assert_eq!(config.max_age_days, None);

        let toml_str = r#"
max_age_days = 30

[[orgs]]
name = "solo"
"#;
        let config: Config = toml::from_str(toml_str).unwrap();
        assert_eq!(config.max_age_days, Some(30));
    }

    #[test]
    fn max_age_days_zero_normalized_on_load() {
        let path = std::env::temp_dir().join(format!("relay-config-test-{}", std::process::id()));
        let contents = r#"
max_age_days = 0

[[orgs]]
name = "solo"
"#;
        fs::write(&path, contents).unwrap();
        let config = load_config(Some(&path)).unwrap();
        assert_eq!(config.max_age_days, None);
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn cache_enabled_defaults_true() {
        let toml_str = r#"
[[orgs]]
name = "solo"
"#;
        let config: Config = toml::from_str(toml_str).unwrap();
        assert!(config.cache_enabled);
        assert_eq!(config.cache_path, None);
    }

    #[test]
    fn cache_enabled_can_be_disabled() {
        let toml_str = r#"
cache_enabled = false

[[orgs]]
name = "solo"
"#;
        let config: Config = toml::from_str(toml_str).unwrap();
        assert!(!config.cache_enabled);
    }

    #[test]
    fn cache_path_parses() {
        let toml_str = r#"
cache_path = "/tmp/relay-snapshot.json"

[[orgs]]
name = "solo"
"#;
        let config: Config = toml::from_str(toml_str).unwrap();
        assert_eq!(
            config.cache_path.as_deref(),
            Some(Path::new("/tmp/relay-snapshot.json"))
        );
    }

    #[test]
    fn cache_path_empty_normalized_on_load() {
        let path = std::env::temp_dir().join(format!("relay-cache-cfg-{}", std::process::id()));
        let contents = r#"
cache_path = ""

[[orgs]]
name = "solo"
"#;
        fs::write(&path, contents).unwrap();
        let config = load_config(Some(&path)).unwrap();
        assert_eq!(config.cache_path, None);
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn parse_include_repos_and_matches_repo() {
        let toml_str = r#"
[[orgs]]
name = "acme"
include_repos = ["api", "acme/web"]
exclude_repos = ["acme/legacy"]
"#;
        let config: Config = toml::from_str(toml_str).unwrap();
        let org = &config.orgs[0];
        assert_eq!(org.include_repos, vec!["api", "acme/web"]);
        assert_eq!(org.normalized_include_repos(), vec!["acme/api", "acme/web"]);

        assert!(org.matches_repo("acme/api"));
        assert!(org.matches_repo("api"));
        assert!(org.matches_repo("ACME/API"));
        assert!(org.matches_repo("acme/web"));
        assert!(!org.matches_repo("acme/other"));
        assert!(!org.matches_repo("acme/legacy"));
    }

    #[test]
    fn matches_repo_empty_include_tracks_all_except_excludes() {
        let org = OrgConfig {
            name: "solo".into(),
            host: "github.com".into(),
            verify_repo: None,
            include_repos: vec![],
            exclude_repos: vec!["solo/archived".into()],
        };
        assert!(org.matches_repo("solo/anything"));
        assert!(!org.matches_repo("solo/archived"));
        assert!(!org.matches_repo("archived"));
    }

    #[test]
    fn from_cli_targets_groups_repos_and_validates_format() {
        let config = from_cli_targets(
            vec![],
            vec![
                "acme/web".into(),
                "acme/cli".into(),
                "acme-labs/experiments".into(),
            ],
            Some("github.com".into()),
        )
        .unwrap();
        config.validate().unwrap();
        assert_eq!(config.orgs.len(), 2);
        assert_eq!(config.orgs[0].name, "acme");
        assert_eq!(config.orgs[0].include_repos, vec!["acme/web", "acme/cli"]);
        assert_eq!(config.orgs[1].name, "acme-labs");
        assert_eq!(config.orgs[1].include_repos, vec!["acme-labs/experiments"]);

        let err = from_cli_targets(vec![], vec!["not-a-repo".into()], None).unwrap_err();
        assert!(err
            .to_string()
            .contains("--repo must be in owner/repo format"));
    }

    #[test]
    fn from_cli_targets_skips_repo_when_org_is_full_org() {
        let config = from_cli_targets(vec!["acme".into()], vec!["acme/web".into()], None).unwrap();
        assert_eq!(config.orgs.len(), 1);
        assert!(config.orgs[0].include_repos.is_empty());
    }

    #[test]
    fn load_config_trims_include_repos() {
        let path = std::env::temp_dir().join(format!("relay-include-repos-{}", std::process::id()));
        let contents = r#"
[[orgs]]
name = "acme"
include_repos = ["  api  ", ""]
"#;
        fs::write(&path, contents).unwrap();
        let config = load_config(Some(&path)).unwrap();
        assert_eq!(config.orgs[0].include_repos, vec!["api"]);
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn web_config_defaults_when_omitted() {
        let toml_str = r#"
[[orgs]]
name = "solo"
"#;
        let config: Config = toml::from_str(toml_str).unwrap();
        assert_eq!(config.web, WebConfig::default());
        assert!(!config.web.enabled);
        assert_eq!(config.web.bind, "127.0.0.1");
        assert_eq!(config.web.port, 7878);
        assert!(!config.web.open_browser);
    }

    #[test]
    fn web_config_parses_section() {
        let toml_str = r#"
[web]
enabled = true
bind = "0.0.0.0"
port = 9000
open_browser = true

[[orgs]]
name = "solo"
"#;
        let config: Config = toml::from_str(toml_str).unwrap();
        assert!(config.web.enabled);
        assert_eq!(config.web.bind, "0.0.0.0");
        assert_eq!(config.web.port, 9000);
        assert!(config.web.open_browser);
        config.validate().unwrap();
    }

    #[test]
    fn validate_web_enabled_rejects_empty_bind() {
        let config = Config {
            refresh_interval_secs: 120,
            show_detail_pane: true,
            default_sort: SortOrder::Updated,
            hide_merge_queue: false,
            hide_created_only_issues: false,
            max_age_days: None,
            theme: ThemeConfig::default(),
            cache_enabled: true,
            cache_path: None,
            web: WebConfig {
                enabled: true,
                bind: "   ".into(),
                ..WebConfig::default()
            },
            orgs: vec![OrgConfig {
                name: "solo".into(),
                host: "github.com".into(),
                verify_repo: None,
                include_repos: vec![],
                exclude_repos: vec![],
            }],
        };
        let err = config.validate().unwrap_err();
        assert!(err.to_string().contains("web.bind"));
    }

    #[test]
    fn validate_web_enabled_rejects_zero_port() {
        let config = Config {
            refresh_interval_secs: 120,
            show_detail_pane: true,
            default_sort: SortOrder::Updated,
            hide_merge_queue: false,
            hide_created_only_issues: false,
            max_age_days: None,
            theme: ThemeConfig::default(),
            cache_enabled: true,
            cache_path: None,
            web: WebConfig {
                enabled: true,
                port: 0,
                ..WebConfig::default()
            },
            orgs: vec![OrgConfig {
                name: "solo".into(),
                host: "github.com".into(),
                verify_repo: None,
                include_repos: vec![],
                exclude_repos: vec![],
            }],
        };
        let err = config.validate().unwrap_err();
        assert!(err.to_string().contains("web.port"));
    }

    #[test]
    fn load_config_trims_web_bind() {
        let path = std::env::temp_dir().join(format!("relay-web-bind-{}", std::process::id()));
        let contents = r#"
[web]
bind = "  192.168.1.1  "

[[orgs]]
name = "solo"
"#;
        fs::write(&path, contents).unwrap();
        let config = load_config(Some(&path)).unwrap();
        assert_eq!(config.web.bind, "192.168.1.1");
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn starter_config_documents_web_section() {
        let starter = starter_config_toml();
        assert!(starter.contains("# [web]"));
        assert!(starter.contains("# enabled = false"));
        assert!(starter.contains(r#"# bind = "127.0.0.1""#));
        assert!(starter.contains("# port = 7878"));
        assert!(starter.contains("# open_browser = false"));
    }
}
