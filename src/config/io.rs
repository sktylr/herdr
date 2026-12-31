use std::path::{Path, PathBuf};

use tracing::warn;

use super::{model::LoadedConfig, Config, CONFIG_PATH_ENV_VAR};

const KNOWN_TOP_LEVEL_CONFIG_KEYS: &[&str] = &[
    "advanced",
    "experimental",
    "keys",
    "onboarding",
    "remote",
    "server",
    "session",
    "terminal",
    "theme",
    "ui",
    "update",
    "worktrees",
];

pub fn app_dir_name() -> &'static str {
    if cfg!(debug_assertions) {
        "herdr-dev"
    } else {
        "herdr"
    }
}

pub fn config_dir() -> PathBuf {
    if let Ok(dir) = std::env::var("XDG_CONFIG_HOME") {
        return PathBuf::from(dir).join(app_dir_name());
    }
    platform_config_dir()
}

pub fn state_dir() -> PathBuf {
    if let Ok(dir) = std::env::var("XDG_STATE_HOME") {
        return PathBuf::from(dir).join(app_dir_name());
    }
    platform_state_dir()
}

#[cfg(windows)]
fn platform_config_dir() -> PathBuf {
    if let Ok(dir) = std::env::var("APPDATA") {
        return PathBuf::from(dir).join(app_dir_name());
    }
    if let Ok(profile) = std::env::var("USERPROFILE") {
        return PathBuf::from(profile)
            .join("AppData")
            .join("Roaming")
            .join(app_dir_name());
    }
    if let Ok(home) = std::env::var("HOME") {
        return PathBuf::from(home).join(format!(".config/{}", app_dir_name()));
    }
    std::env::temp_dir().join(app_dir_name())
}

#[cfg(not(windows))]
fn platform_config_dir() -> PathBuf {
    if let Ok(home) = std::env::var("HOME") {
        PathBuf::from(home).join(format!(".config/{}", app_dir_name()))
    } else {
        std::env::temp_dir().join(app_dir_name())
    }
}

#[cfg(windows)]
fn platform_state_dir() -> PathBuf {
    if let Ok(dir) = std::env::var("LOCALAPPDATA") {
        return PathBuf::from(dir).join(app_dir_name());
    }
    if let Ok(profile) = std::env::var("USERPROFILE") {
        return PathBuf::from(profile)
            .join("AppData")
            .join("Local")
            .join(app_dir_name());
    }
    if let Ok(home) = std::env::var("HOME") {
        return PathBuf::from(home).join(format!(".local/state/{}", app_dir_name()));
    }
    std::env::temp_dir().join(format!("{}-state", app_dir_name()))
}

#[cfg(not(windows))]
fn platform_state_dir() -> PathBuf {
    if let Ok(home) = std::env::var("HOME") {
        PathBuf::from(home).join(format!(".local/state/{}", app_dir_name()))
    } else {
        std::env::temp_dir().join(format!("{}-state", app_dir_name()))
    }
}

/// Normalize UTF-8 byte-order marks in config text.
///
/// TOML tolerates a single BOM at the very start of the document, but a BOM at
/// the start of a later line makes the parser reject the whole file. A
/// line-oriented edit can displace a leading BOM into the middle of the file,
/// so drop line-start BOMs that the TOML parser actually rejects. A U+FEFF that
/// is valid string data is kept, because its parse error would not point at it.
fn normalize_utf8_bom(content: &str) -> String {
    let content = content.strip_prefix('\u{feff}').unwrap_or(content);
    if !content.contains('\u{feff}') {
        return content.to_owned();
    }

    let mut normalized = content.to_owned();
    while let Err(error) = normalized.parse::<toml::Value>() {
        let Some(span) = error.span() else {
            break;
        };
        if normalized.get(span.clone()) != Some("\u{feff}") {
            break;
        }
        normalized.replace_range(span, "");
    }
    normalized
}

pub(super) fn read_optional_config(path: &Path) -> std::io::Result<Option<String>> {
    match std::fs::read_to_string(path) {
        Ok(content) => Ok(Some(normalize_utf8_bom(&content))),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(err),
    }
}

const CONFIG_FILE_KEY: &str = "config_file";
const CONFIG_OVERRIDE_KEY: &str = "config_override";
// Simple renames within a section, in (canonical, legacy) order.
const CONFIG_ALIASES: &[(&str, &str)] = &[
    (
        "advanced.scrollback_limit_bytes",
        "advanced.scrollback_lines",
    ),
    ("keys.zoom", "keys.fullscreen"),
];

fn ordinary_config_alias(key: &str) -> Option<(&'static str, &'static str)> {
    CONFIG_ALIASES
        .iter()
        .copied()
        .find(|&(canonical_key, alias_key)| key == canonical_key || key == alias_key)
}

fn canonicalize_config_aliases(config: &mut toml::Table) {
    for (canonical_key, alias_key) in CONFIG_ALIASES {
        let Some((section, canonical)) = canonical_key.split_once('.') else {
            continue;
        };
        let Some((alias_section, alias)) = alias_key.split_once('.') else {
            continue;
        };
        if section != alias_section {
            continue;
        }
        if let Some(table) = config.get_mut(section).and_then(toml::Value::as_table_mut) {
            // Keep both spellings when a single file defines both, so serde can report it.
            if !table.contains_key(canonical) {
                if let Some(value) = table.remove(alias) {
                    table.insert(canonical.to_owned(), value);
                }
            }
        }
    }
}

fn merge_config_tables(base: &mut toml::Table, overrides: toml::Table) {
    for (key, value) in overrides {
        match (base.get_mut(&key), value) {
            (Some(toml::Value::Table(base_table)), toml::Value::Table(override_table)) => {
                merge_config_tables(base_table, override_table);
            }
            (_, value) => {
                base.insert(key, value);
            }
        }
    }
}

fn config_layer_path(path: &Path, key: &str, value: &toml::Value) -> Result<PathBuf, String> {
    let Some(name) = value.as_str().filter(|name| !name.is_empty()) else {
        return Err(format!(
            "config parse error: {key} in {} must be a non-empty path string",
            path.display()
        ));
    };
    Ok(path.parent().unwrap_or_else(|| Path::new(".")).join(name))
}

fn read_config_layer(path: &Path, layer: &str) -> Result<toml::Table, String> {
    let content = std::fs::read_to_string(path)
        .map_err(|err| format!("config read error: {layer} file {}: {err}", path.display()))?;
    let mut table = normalize_utf8_bom(&content)
        .parse::<toml::Table>()
        .map_err(|err| format!("config parse error: {layer} file {}: {err}", path.display()))?;
    if let Some(key) = [CONFIG_FILE_KEY, CONFIG_OVERRIDE_KEY]
        .into_iter()
        .find(|key| table.contains_key(*key))
    {
        return Err(format!(
            "config parse error: {key} is only allowed in the entry config (found in {})",
            path.display()
        ));
    }
    canonicalize_config_aliases(&mut table);
    Ok(table)
}

fn read_config_observing_layers(
    path: &Path,
    mut observe: impl FnMut(&Path, &toml::Table),
) -> Result<Option<String>, String> {
    let Some(content) =
        read_optional_config(path).map_err(|err| format!("config read error: {err}"))?
    else {
        return Ok(None);
    };
    // Preserve the usual parser diagnostics and source locations for the entry file.
    let Ok(mut entry) = content.parse::<toml::Table>() else {
        return Ok(Some(content));
    };
    let files = entry.remove(CONFIG_FILE_KEY);
    let legacy_override = entry.remove(CONFIG_OVERRIDE_KEY);
    if files.is_none() && legacy_override.is_none() {
        observe(path, &entry);
        return Ok(Some(content));
    }
    canonicalize_config_aliases(&mut entry);
    observe(path, &entry);
    if let Some(files) = files {
        let toml::Value::Array(files) = files else {
            return Err(format!(
                "config parse error: {CONFIG_FILE_KEY} in {} must be an array of paths",
                path.display()
            ));
        };
        for value in files {
            let layer_path = config_layer_path(path, CONFIG_FILE_KEY, &value)?;
            let layer = read_config_layer(&layer_path, "included")?;
            observe(&layer_path, &layer);
            merge_config_tables(&mut entry, layer);
        }
    }
    if let Some(value) = legacy_override {
        let layer_path = config_layer_path(path, CONFIG_OVERRIDE_KEY, &value)?;
        let layer = read_config_layer(&layer_path, "override")?;
        observe(&layer_path, &layer);
        merge_config_tables(&mut entry, layer);
    }
    toml::to_string(&entry)
        .map(Some)
        .map_err(|err| format!("config parse error: could not merge config: {err}"))
}

fn config_table_value<'a>(table: &'a toml::Table, key: &str) -> Option<&'a toml::Value> {
    let mut parts = key.split('.');
    let mut value = table.get(parts.next()?)?;
    for part in parts {
        value = value.get(part)?;
    }
    Some(value)
}

fn config_json_value<'a>(value: &'a serde_json::Value, key: &str) -> Option<&'a serde_json::Value> {
    key.split('.')
        .try_fold(value, |value, part| value.get(part))
}

pub(crate) struct ConfigExplanation {
    pub(crate) value: serde_json::Value,
    pub(crate) sources: Vec<PathBuf>,
    pub(crate) invalid_config: bool,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct SettingsConfigSources {
    pub(crate) theme_name: Option<String>,
    pub(crate) theme_auto_switch: Option<String>,
    pub(crate) status_indicators: Option<String>,
    pub(crate) sound_enabled: Option<String>,
    pub(crate) toast_delivery: Option<String>,
}

const SETTINGS_SOURCE_KEYS: [&str; 6] = [
    "theme.name",
    "theme.auto_switch",
    "ui.status_indicators",
    "ui.sound.enabled",
    "ui.toast.delivery",
    "ui.toast.enabled",
];

fn read_config_with_sources<const N: usize>(
    path: &Path,
    keys: [Option<&str>; N],
    sources: &mut [Option<PathBuf>; N],
) -> Result<Option<String>, String> {
    read_config_observing_layers(path, |file, layer| {
        for (key, source) in keys.into_iter().zip(&mut *sources) {
            if key.is_some_and(|key| config_table_value(layer, key).is_some()) {
                *source = Some(file.to_path_buf());
            }
        }
    })
}

fn observe_settings_config(path: &Path) -> Result<(Option<String>, [Option<PathBuf>; 6]), String> {
    let mut sources = Default::default();
    let content = read_config_with_sources(path, SETTINGS_SOURCE_KEYS.map(Some), &mut sources)?;
    Ok((content, sources))
}

fn settings_sources_from_observation(
    path: &Path,
    content: &str,
    paths: [Option<PathBuf>; 6],
    invalid_sections: &[String],
    auto_switch: bool,
) -> SettingsConfigSources {
    if !paths.iter().flatten().any(|source| source != path) {
        return SettingsConfigSources::default();
    }
    let Ok(table) = content.parse::<toml::Table>() else {
        return SettingsConfigSources::default();
    };
    let [theme_name, theme_auto_switch, status_indicators, sound_enabled, delivery, legacy_enabled] =
        std::array::from_fn(|index| {
            let key = SETTINGS_SOURCE_KEYS[index];
            let (section, _) = key.split_once('.')?;
            let source = paths[index].as_deref().filter(|source| *source != path)?;
            if invalid_sections.iter().any(|invalid| invalid == section) {
                return None;
            }
            config_table_value(&table, key)?;
            Some(source.file_name()?.to_string_lossy().into_owned())
        });
    SettingsConfigSources {
        theme_name,
        theme_auto_switch: if auto_switch { theme_auto_switch } else { None },
        status_indicators,
        sound_enabled,
        toast_delivery: if config_table_value(&table, "ui.toast.delivery").is_some() {
            delivery
        } else {
            legacy_enabled
        },
    }
}

pub(crate) fn explain_config_key(path: &Path, key: &str) -> Result<ConfigExplanation, String> {
    use serde_json::Value;

    if key.split('.').any(str::is_empty) {
        return Err("config key must be a non-empty dotted key".into());
    }
    let (canonical_key, alternate) = match ordinary_config_alias(key) {
        Some((canonical, alias)) => (canonical, Some(alias)),
        None => match key {
            "keys.prefix" => ("keys.prefix", Some("keys.extra_prefixes")),
            "ui.toast.delivery" | "ui.toast.enabled" => {
                ("ui.toast.delivery", Some("ui.toast.enabled"))
            }
            "terminal.kitty_graphics" | "experimental.kitty_graphics" => (
                "terminal.kitty_graphics",
                Some("experimental.kitty_graphics"),
            ),
            _ => (key, None),
        },
    };
    let mut sources = [None, None];
    let candidates = [Some(canonical_key), alternate];
    let content = read_config_with_sources(path, candidates, &mut sources);
    let config_and_table = content.and_then(|content| {
        let Some(content) = content else {
            return Ok((Config::default(), toml::Table::new()));
        };
        let config = toml::from_str::<Config>(&content).map_err(|error| error.to_string())?;
        let table = content
            .parse::<toml::Table>()
            .map_err(|error| error.to_string())?;
        Ok((config, table))
    });
    let invalid_config = config_and_table.is_err();
    let (config, configured) = config_and_table.unwrap_or_default();
    for (candidate, source) in candidates.into_iter().zip(&mut sources) {
        if candidate
            .and_then(|candidate| config_table_value(&configured, candidate))
            .is_none()
        {
            *source = None;
        }
    }
    let typed = serde_json::to_value(&config).map_err(|error| error.to_string())?;
    let value = match canonical_key {
        "onboarding" => Value::Bool(config.should_show_onboarding()),
        "terminal.kitty_graphics" => Value::Bool(config.kitty_graphics_enabled()),
        "ui.mouse_scroll_lines" => Value::from(config.ui.mouse_scroll_lines()),
        "keys.command" => {
            serde_json::to_value(&config.keys.command).map_err(|error| error.to_string())?
        }
        "keys.extra_prefixes" => config_table_value(&configured, canonical_key)
            .map(serde_json::to_value)
            .transpose()
            .map_err(|error| error.to_string())?
            .unwrap_or_else(|| Value::Array(Vec::new())),
        _ => match config_json_value(&typed, canonical_key) {
            Some(value) => value.clone(),
            None => {
                let Some(color_key) = canonical_key.strip_prefix("theme.custom.") else {
                    return Err(format!("unknown config key: {key}"));
                };
                let colors = super::theme::CustomThemeColors {
                    light: Some(super::theme::ModeThemeColors::default()),
                    dark: Some(super::theme::ModeThemeColors::default()),
                    ..Default::default()
                };
                let colors = serde_json::to_value(colors).map_err(|error| error.to_string())?;
                config_json_value(&colors, color_key)
                    .filter(|value| value.is_null())
                    .cloned()
                    .ok_or_else(|| format!("unknown config key: {key}"))?
            }
        },
    };
    if value.is_object()
        || matches!(
            canonical_key,
            "theme.custom" | "theme.custom.light" | "theme.custom.dark"
        )
    {
        return Err(format!(
            "config explain expects a setting, not a table: {key}"
        ));
    }

    let [primary_source, alternate_source] = sources;
    let sources = if canonical_key == "keys.prefix" && primary_source != alternate_source {
        primary_source.into_iter().chain(alternate_source).collect()
    } else {
        primary_source.or(alternate_source).into_iter().collect()
    };
    Ok(ConfigExplanation {
        value,
        sources,
        invalid_config,
    })
}

impl Config {
    pub fn load() -> LoadedConfig {
        let path = config_path();
        let (content, source_paths) = match observe_settings_config(&path) {
            Ok((Some(content), paths)) => (content, paths),
            Ok((None, _)) => {
                return LoadedConfig {
                    config: Self::default(),
                    diagnostics: Vec::new(),
                    invalid_sections: Vec::new(),
                    settings_sources: SettingsConfigSources::default(),
                };
            }
            Err(err) => {
                warn!(err = %err, "could not load config, using defaults");
                return LoadedConfig {
                    config: Self::default(),
                    diagnostics: vec![format!("{err}; using defaults")],
                    invalid_sections: Vec::new(),
                    settings_sources: SettingsConfigSources::default(),
                };
            }
        };

        match deserialize_with_ignored::<Config, _>(toml::Deserializer::new(&content)) {
            Ok((config, ignored_keys)) => {
                let (unknown_sections, mut diagnostics) =
                    unknown_top_level_sections_from_str(&content);
                diagnostics.extend(unknown_config_key_diagnostics(
                    ignored_keys
                        .into_iter()
                        .filter(|path| {
                            !matches!(path.as_slice(), [ConfigKeyPathSegment::Key(key)] if unknown_sections.contains(key))
                        })
                        .collect(),
                    None,
                ));
                diagnostics.extend(config.collect_diagnostics());
                let settings_sources = settings_sources_from_observation(
                    &path,
                    &content,
                    source_paths,
                    &[],
                    config.theme.auto_switch,
                );
                LoadedConfig {
                    config,
                    diagnostics,
                    invalid_sections: Vec::new(),
                    settings_sources,
                }
            }
            Err(err) => {
                warn!(err = %err, "config parse error, using defaults");
                LoadedConfig {
                    config: Self::default(),
                    diagnostics: vec![format!("config parse error: {err}; using defaults")],
                    invalid_sections: Vec::new(),
                    settings_sources: SettingsConfigSources::default(),
                }
            }
        }
    }
}

pub(super) fn resolve_config_relative_path(path: &Path) -> PathBuf {
    if path.is_absolute() {
        return path.to_path_buf();
    }

    config_path()
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join(path)
}

pub fn config_path() -> PathBuf {
    if let Ok(path) = std::env::var(CONFIG_PATH_ENV_VAR) {
        return PathBuf::from(path);
    }
    config_dir().join("config.toml")
}

pub fn config_diagnostic_summary(diagnostics: &[String]) -> Option<String> {
    if diagnostics.is_empty() {
        return None;
    }

    let target = config_path()
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("config.toml")
        .to_string();
    let read_error = diagnostics
        .iter()
        .any(|diagnostic| diagnostic.starts_with("config read error:"));
    let impact = if diagnostics
        .iter()
        .any(|diagnostic| diagnostic.contains("using defaults"))
    {
        if read_error {
            " unreadable; using defaults"
        } else {
            " invalid; using defaults"
        }
    } else if diagnostics
        .iter()
        .any(|diagnostic| diagnostic.contains("keeping current config"))
    {
        if read_error {
            " unreadable; keeping current config"
        } else {
            " invalid; keeping current config"
        }
    } else if diagnostics
        .iter()
        .all(|diagnostic| diagnostic.starts_with("unknown config key "))
    {
        " has unknown keys"
    } else {
        ""
    };

    Some(format!("{target}{impact}; herdr config check"))
}

pub fn load_live_config() -> Result<LoadedConfig, Vec<String>> {
    let path = config_path();
    let (content, source_paths) = match observe_settings_config(&path) {
        Ok((Some(content), paths)) => (content, paths),
        Ok((None, _)) => {
            return Ok(LoadedConfig {
                config: Config::default(),
                diagnostics: Vec::new(),
                invalid_sections: Vec::new(),
                settings_sources: SettingsConfigSources::default(),
            });
        }
        Err(err) => {
            return Err(vec![format!("{err}; keeping current config")]);
        }
    };
    let mut loaded = load_live_config_from_str(&content)?;
    loaded.settings_sources = settings_sources_from_observation(
        &path,
        &content,
        source_paths,
        &loaded.invalid_sections,
        loaded.config.theme.auto_switch,
    );
    Ok(loaded)
}

fn load_live_config_from_str(content: &str) -> Result<LoadedConfig, Vec<String>> {
    let value = content
        .parse::<toml::Value>()
        .map_err(|err| vec![format!("config parse error: {err}; keeping current config")])?;
    let table = value.as_table().ok_or_else(|| {
        vec![
            "config parse error: top-level config must be a table; keeping current config"
                .to_string(),
        ]
    })?;

    let mut config = Config::default();
    let mut diagnostics = unknown_top_level_section_diagnostics(table);
    diagnostics.extend(unknown_top_level_config_key_diagnostics(table));
    let mut invalid_sections = Vec::new();

    if let Some(value) = table.get("onboarding") {
        match value.clone().try_into::<Option<bool>>() {
            Ok(onboarding) => config.onboarding = onboarding,
            Err(err) => diagnostics.push(format!(
                "invalid onboarding setting: {err}; keeping current onboarding state"
            )),
        }
    }

    load_live_section(
        table,
        "theme",
        "theme config",
        &mut diagnostics,
        &mut invalid_sections,
        |section| config.theme = section,
    );
    load_live_section(
        table,
        "keys",
        "keybinding config",
        &mut diagnostics,
        &mut invalid_sections,
        |section| config.keys = section,
    );
    load_live_section(
        table,
        "terminal",
        "terminal config",
        &mut diagnostics,
        &mut invalid_sections,
        |section| config.terminal = section,
    );
    load_live_section(
        table,
        "session",
        "session config",
        &mut diagnostics,
        &mut invalid_sections,
        |section| config.session = section,
    );
    load_live_section(
        table,
        "server",
        "server config",
        &mut diagnostics,
        &mut invalid_sections,
        |section| config.server = section,
    );
    load_live_section(
        table,
        "update",
        "update config",
        &mut diagnostics,
        &mut invalid_sections,
        |section| config.update = section,
    );
    load_live_section(
        table,
        "ui",
        "ui config",
        &mut diagnostics,
        &mut invalid_sections,
        |section| config.ui = section,
    );
    load_live_section(
        table,
        "advanced",
        "advanced config",
        &mut diagnostics,
        &mut invalid_sections,
        |section| config.advanced = section,
    );
    load_live_section(
        table,
        "worktrees",
        "worktree config",
        &mut diagnostics,
        &mut invalid_sections,
        |section| config.worktrees = section,
    );
    load_live_section(
        table,
        "experimental",
        "experimental config",
        &mut diagnostics,
        &mut invalid_sections,
        |section| config.experimental = section,
    );
    load_live_section(
        table,
        "remote",
        "remote config",
        &mut diagnostics,
        &mut invalid_sections,
        |section| config.remote = section,
    );

    diagnostics.extend(config.theme.diagnostics());

    Ok(LoadedConfig {
        config,
        diagnostics,
        invalid_sections,
        settings_sources: SettingsConfigSources::default(),
    })
}

fn unknown_top_level_sections_from_str(content: &str) -> (Vec<String>, Vec<String>) {
    let Ok(value) = content.parse::<toml::Value>() else {
        return (Vec::new(), Vec::new());
    };
    let Some(table) = value.as_table() else {
        return (Vec::new(), Vec::new());
    };

    let mut keys = Vec::new();
    let mut diagnostics = Vec::new();
    for (key, value) in table {
        if let Some(diagnostic) = unknown_top_level_section_diagnostic(key, value) {
            keys.push(key.clone());
            diagnostics.push(diagnostic);
        }
    }
    (keys, diagnostics)
}

fn unknown_top_level_section_diagnostics(
    table: &toml::map::Map<String, toml::Value>,
) -> Vec<String> {
    table
        .iter()
        .filter_map(|(key, value)| unknown_top_level_section_diagnostic(key, value))
        .collect()
}

fn unknown_top_level_section_diagnostic(key: &str, value: &toml::Value) -> Option<String> {
    if KNOWN_TOP_LEVEL_CONFIG_KEYS.contains(&key) {
        return None;
    }

    let header = if value.is_table() {
        format!("[{key}]")
    } else if value
        .as_array()
        .is_some_and(|items| !items.is_empty() && items.iter().all(toml::Value::is_table))
    {
        format!("[[{key}]]")
    } else {
        return None;
    };

    if key == "toast" {
        Some(format!(
            "unknown config section {header}; did you mean [ui.toast]? ignoring section"
        ))
    } else {
        Some(format!("unknown config section {header}; ignoring section"))
    }
}

fn unknown_top_level_config_key_diagnostics(
    table: &toml::map::Map<String, toml::Value>,
) -> Vec<String> {
    let paths = table
        .iter()
        .filter(|(key, value)| {
            !KNOWN_TOP_LEVEL_CONFIG_KEYS.contains(&key.as_str())
                && unknown_top_level_section_diagnostic(key, value).is_none()
        })
        .map(|(key, _)| vec![ConfigKeyPathSegment::Key(key.clone())])
        .collect();
    unknown_config_key_diagnostics(paths, None)
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum ConfigKeyPathSegment {
    Key(String),
    Index(usize),
}

fn config_key_path(path: &serde_ignored::Path<'_>) -> Vec<ConfigKeyPathSegment> {
    fn visit(path: &serde_ignored::Path<'_>, segments: &mut Vec<ConfigKeyPathSegment>) {
        match path {
            serde_ignored::Path::Root => {}
            serde_ignored::Path::Seq { parent, index } => {
                visit(parent, segments);
                segments.push(ConfigKeyPathSegment::Index(*index));
            }
            serde_ignored::Path::Map { parent, key } => {
                visit(parent, segments);
                segments.push(ConfigKeyPathSegment::Key(key.clone()));
            }
            serde_ignored::Path::Some { parent }
            | serde_ignored::Path::NewtypeStruct { parent }
            | serde_ignored::Path::NewtypeVariant { parent } => visit(parent, segments),
        }
    }

    let mut segments = Vec::new();
    visit(path, &mut segments);
    segments
}

fn format_config_key_path(path: &[ConfigKeyPathSegment]) -> String {
    path.iter()
        .map(|segment| match segment {
            ConfigKeyPathSegment::Key(key)
                if !key.is_empty()
                    && key.bytes().all(|byte| {
                        byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-')
                    }) =>
            {
                key.clone()
            }
            ConfigKeyPathSegment::Key(key) => toml::Value::String(key.clone()).to_string(),
            ConfigKeyPathSegment::Index(index) => index.to_string(),
        })
        .collect::<Vec<_>>()
        .join(".")
}

fn unknown_config_key_diagnostics(
    paths: Vec<Vec<ConfigKeyPathSegment>>,
    section: Option<&str>,
) -> Vec<String> {
    let mut paths: Vec<Vec<ConfigKeyPathSegment>> = paths
        .into_iter()
        .map(|mut path| {
            if let Some(section) = section {
                path.insert(0, ConfigKeyPathSegment::Key(section.to_string()));
            }
            path
        })
        .collect();
    paths.sort();
    paths.dedup();
    paths
        .into_iter()
        .map(|path| {
            format!(
                "unknown config key {}; ignoring key",
                format_config_key_path(&path)
            )
        })
        .collect()
}

fn deserialize_with_ignored<'de, T, D>(
    deserializer: D,
) -> Result<(T, Vec<Vec<ConfigKeyPathSegment>>), D::Error>
where
    T: serde::Deserialize<'de>,
    D: serde::Deserializer<'de>,
{
    let mut ignored = Vec::new();
    let value = serde_ignored::deserialize(deserializer, |path| {
        ignored.push(config_key_path(&path));
    })?;
    Ok((value, ignored))
}

fn load_live_section<T>(
    table: &toml::map::Map<String, toml::Value>,
    section: &'static str,
    label: &str,
    diagnostics: &mut Vec<String>,
    invalid_sections: &mut Vec<String>,
    apply: impl FnOnce(T),
) where
    T: serde::de::DeserializeOwned,
{
    let Some(value) = table.get(section) else {
        return;
    };

    match deserialize_with_ignored(value.clone()) {
        Ok((section_config, ignored_keys)) => {
            diagnostics.extend(unknown_config_key_diagnostics(ignored_keys, Some(section)));
            apply(section_config);
        }
        Err(err) => {
            diagnostics.push(format!(
                "invalid {label}: {err}; keeping current {section} settings"
            ));
            invalid_sections.push(section.to_string());
        }
    }
}

pub(crate) fn upsert_top_level_bool(content: &str, key: &str, value: bool) -> String {
    let replacement = format!("{key} = {value}");
    let mut lines: Vec<String> = content.lines().map(|line| line.to_string()).collect();
    let mut in_section = false;

    for line in &mut lines {
        let trimmed = line.trim();
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            in_section = true;
            continue;
        }
        if in_section {
            continue;
        }
        if trimmed.starts_with(&format!("{key} ")) || trimmed.starts_with(&format!("{key}=")) {
            *line = replacement.clone();
            return lines.join("\n") + "\n";
        }
    }

    if lines.is_empty() {
        format!("{replacement}\n")
    } else {
        format!("{replacement}\n{}\n", lines.join("\n").trim_end())
    }
}

/// Write a key = value pair in a TOML section (creates section if missing).
pub fn upsert_section_value(content: &str, section: &str, key: &str, value: &str) -> String {
    upsert_section_raw(content, section, key, value)
}

pub fn upsert_section_bool(content: &str, section: &str, key: &str, value: bool) -> String {
    upsert_section_raw(content, section, key, &value.to_string())
}

pub fn remove_section_key(content: &str, section: &str, key: &str) -> String {
    let header = format!("[{section}]");
    let lines: Vec<&str> = content.lines().collect();
    let mut result = Vec::new();
    let mut i = 0;
    let mut in_section = false;

    while i < lines.len() {
        let line = lines[i];
        let trimmed = line.trim();

        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            in_section = trimmed == header;
            result.push(line.to_string());
            i += 1;
            continue;
        }

        if in_section
            && (trimmed.starts_with(&format!("{key} ")) || trimmed.starts_with(&format!("{key}=")))
        {
            i += 1;
            continue;
        }

        result.push(line.to_string());
        i += 1;
    }

    result.join("\n") + "\n"
}

pub fn remove_keybinding_config_sections(content: &str) -> (String, bool) {
    let mut result = Vec::new();
    let mut removed = false;
    let mut skipping_key_section = false;
    let mut in_table = false;

    for line in content.lines() {
        let trimmed = line.trim();

        if let Some(table_name) = toml_table_header_name(trimmed) {
            in_table = true;
            skipping_key_section = is_keys_table_name(table_name);
            if skipping_key_section {
                removed = true;
                continue;
            }
        } else if skipping_key_section || (!in_table && is_top_level_keys_assignment(trimmed)) {
            removed = true;
            continue;
        }

        result.push(line.to_string());
    }

    let mut updated = result.join("\n");
    if content.ends_with('\n') || !updated.is_empty() {
        updated.push('\n');
    }
    (updated, removed)
}

fn toml_table_header_name(trimmed: &str) -> Option<&str> {
    if let Some(name) = trimmed
        .strip_prefix("[[")
        .and_then(|value| value.strip_suffix("]]"))
    {
        return Some(name.trim());
    }
    trimmed
        .strip_prefix('[')
        .and_then(|value| value.strip_suffix(']'))
        .map(str::trim)
}

fn is_keys_table_name(name: &str) -> bool {
    name == "keys" || name.starts_with("keys.")
}

fn is_top_level_keys_assignment(trimmed: &str) -> bool {
    trimmed.starts_with("keys ") || trimmed.starts_with("keys=") || trimmed.starts_with("keys.")
}

fn upsert_section_raw(content: &str, section: &str, key: &str, value: &str) -> String {
    let header = format!("[{section}]");
    let assignment = format!("{key} = {value}");
    let lines: Vec<&str> = content.lines().collect();
    let mut result = Vec::new();
    let mut i = 0;
    let mut found_section = false;
    let mut inserted = false;

    while i < lines.len() {
        let line = lines[i];
        let trimmed = line.trim();

        if trimmed == header {
            found_section = true;
            result.push(line.to_string());
            i += 1;

            while i < lines.len() {
                let current = lines[i];
                let current_trimmed = current.trim();
                if current_trimmed.starts_with('[') && current_trimmed.ends_with(']') {
                    if !inserted {
                        result.push(assignment.clone());
                        inserted = true;
                    }
                    break;
                }

                if current_trimmed.starts_with(&format!("{key} "))
                    || current_trimmed.starts_with(&format!("{key}="))
                {
                    result.push(assignment.clone());
                    inserted = true;
                } else {
                    result.push(current.to_string());
                }
                i += 1;
            }

            continue;
        }

        result.push(line.to_string());
        i += 1;
    }

    if !found_section {
        if !result.is_empty() && !result.last().is_some_and(|line| line.trim().is_empty()) {
            result.push(String::new());
        }
        result.push(header);
        result.push(assignment);
    } else if !inserted {
        result.push(assignment);
    }

    result.join("\n") + "\n"
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn upsert_top_level_bool_replaces_existing_value() {
        let content = "onboarding = true\n[keys]\nprefix = \"ctrl+b\"\n";
        let updated = upsert_top_level_bool(content, "onboarding", false);
        assert!(updated.contains("onboarding = false"));
        assert!(!updated.contains("onboarding = true"));
    }

    #[test]
    fn upsert_section_bool_adds_missing_section() {
        let updated = upsert_section_bool("", "ui.toast", "enabled", true);
        assert!(updated.contains("[ui.toast]"));
        assert!(updated.contains("enabled = true"));
    }

    #[test]
    fn remove_section_key_removes_matching_key_from_section() {
        let content =
            "[ui.toast]\nenabled = true\ndelivery = \"herdr\"\n[ui.sound]\nenabled = true\n";
        let updated = remove_section_key(content, "ui.toast", "enabled");
        assert!(!updated.contains("[ui.toast]\nenabled = true"));
        assert!(updated.contains("delivery = \"herdr\""));
        assert!(updated.contains("[ui.sound]\nenabled = true"));
    }

    #[test]
    fn config_diagnostic_summary_uses_compact_actionable_banner() {
        let diagnostics = vec![
            "one".to_string(),
            "two".to_string(),
            "three".to_string(),
            "four".to_string(),
            "five".to_string(),
        ];

        assert_eq!(
            config_diagnostic_summary(&diagnostics).as_deref(),
            Some("config.toml; herdr config check")
        );
    }

    #[test]
    fn config_diagnostic_summary_reports_unknown_keys_compactly() {
        let diagnostics = vec![
            "unknown config key ui.mouse_captur; ignoring key".to_string(),
            "unknown config key keys.new_tabb; ignoring key".to_string(),
        ];

        assert_eq!(
            config_diagnostic_summary(&diagnostics).as_deref(),
            Some("config.toml has unknown keys; herdr config check")
        );
    }

    #[test]
    fn config_diagnostic_summary_keeps_mixed_diagnostics_generic() {
        let diagnostics = vec![
            "invalid ui config: invalid type: string; keeping current ui settings".to_string(),
            "unknown config key keys.new_tabb; ignoring key".to_string(),
        ];

        assert_eq!(
            config_diagnostic_summary(&diagnostics).as_deref(),
            Some("config.toml; herdr config check")
        );
    }

    #[test]
    fn config_diagnostic_summary_reports_default_fallback() {
        let diagnostics = vec![
            "config parse error: TOML parse error at line 33, column 8\n   |\n33 | type = \"popup\"\n   |        ^^^^^^^\nunknown variant `popup`; using defaults"
                .to_string(),
        ];

        assert_eq!(
            config_diagnostic_summary(&diagnostics).as_deref(),
            Some("config.toml invalid; using defaults; herdr config check")
        );
    }

    #[test]
    fn config_diagnostic_summary_reports_unreadable_config_impact() {
        let startup = vec!["config read error: permission denied; using defaults".to_string()];
        assert_eq!(
            config_diagnostic_summary(&startup).as_deref(),
            Some("config.toml unreadable; using defaults; herdr config check")
        );

        let reload =
            vec!["config read error: permission denied; keeping current config".to_string()];
        assert_eq!(
            config_diagnostic_summary(&reload).as_deref(),
            Some("config.toml unreadable; keeping current config; herdr config check")
        );
    }

    #[test]
    fn config_diagnostic_summary_reports_retained_live_config() {
        let diagnostics = vec![
            "config parse error: TOML parse error at line 7, column 4; keeping current config"
                .to_string(),
        ];

        assert_eq!(
            config_diagnostic_summary(&diagnostics).as_deref(),
            Some("config.toml invalid; keeping current config; herdr config check")
        );
    }

    #[test]
    fn config_loaders_layer_a_relative_override_and_report_override_errors() {
        let _guard = crate::config::test_config_env_lock().lock().unwrap();
        let dir =
            std::env::temp_dir().join(format!("herdr-config-override-{}", std::process::id()));
        let base = dir.join("config.toml");
        let personal = dir.join("personal.toml");
        let overrides = dir.join("work.toml");
        std::fs::create_dir_all(&dir).unwrap();
        let personal_settings = r#"
[advanced]
scrollback_lines = 12345
[keys]
zoom = "prefix+z"
[server]
headless_cols = 160
headless_rows = 50
[ui.sound]
enabled = true
[ui.toast]
delivery = "herdr"
"#;
        std::fs::write(
            &base,
            format!("config_override = \"work.toml\"\n{personal_settings}"),
        )
        .unwrap();
        std::fs::write(
            &overrides,
            r#"
[advanced]
scrollback_limit_bytes = 23456
[keys]
fullscreen = "prefix+shift+z"
[server]
headless_rows = 60
[ui.toast]
delivery = "off"
"#,
        )
        .unwrap();

        std::env::set_var(CONFIG_PATH_ENV_VAR, &base);
        let startup = Config::load();
        let reload = load_live_config();
        std::fs::write(personal, personal_settings).unwrap();
        std::fs::write(
            &base,
            "config_file = [\"personal.toml\", \"work.toml\"]\n\
             [server]\nheadless_cols = 161\nheadless_rows = 55\n",
        )
        .unwrap();
        let selected_startup = Config::load();
        let selected_reload = load_live_config();
        std::fs::write(
            &overrides,
            "[advanced]\nscrollback_lines = 12345\nscrollback_limit_bytes = 23456\n",
        )
        .unwrap();
        let duplicate_alias = Config::load();
        std::fs::write(&overrides, "config_file = [\"missing.toml\"]\n").unwrap();
        let nested_override = load_live_config();
        std::fs::remove_file(overrides).unwrap();
        std::fs::write(&base, "config_override = \"work.toml\"\n").unwrap();
        let missing_override = Config::load();
        std::env::remove_var(CONFIG_PATH_ENV_VAR);
        std::fs::remove_dir_all(dir).unwrap();

        let startup_reload = reload.unwrap();
        let selected_reload = selected_reload.unwrap();
        for loaded in [&startup, &startup_reload] {
            assert!(loaded.settings_sources.sound_enabled.is_none());
        }
        for loaded in [&selected_startup, &selected_reload] {
            assert_eq!(
                loaded.settings_sources.sound_enabled.as_deref(),
                Some("personal.toml")
            );
        }
        for loaded in [startup, startup_reload, selected_startup, selected_reload] {
            assert_eq!(
                loaded.settings_sources.toast_delivery.as_deref(),
                Some("work.toml")
            );
            assert!(loaded.diagnostics.is_empty(), "{:?}", loaded.diagnostics);
            assert_eq!(loaded.config.advanced.scrollback_limit_bytes, 23456);
            assert_eq!(
                loaded.config.keys.zoom,
                crate::config::BindingConfig::one("prefix+shift+z")
            );
            assert_eq!(loaded.config.server.headless_cols, 160);
            assert_eq!(loaded.config.server.headless_rows, 60);
            assert!(loaded.config.ui.sound.enabled);
            assert_eq!(
                loaded.config.ui.toast.delivery,
                super::super::ToastDelivery::Off
            );
        }
        assert!(duplicate_alias
            .diagnostics
            .join("\n")
            .contains("duplicate field"));
        let nested_override = nested_override.unwrap_err().join("\n");
        assert!(nested_override.contains("only allowed in the entry config"));
        assert!(nested_override.contains("keeping current config"));
        let missing_override = missing_override.diagnostics.join("\n");
        assert!(missing_override.contains("config read error: override file"));
        assert!(missing_override.contains("work.toml"));
        assert!(missing_override.contains("using defaults"));
    }

    #[test]
    fn merge_config_tables_replaces_arrays_and_values_of_different_types() {
        let mut base = "array = [1, 2]\nscalar = true\n[table]\nkeep = true"
            .parse::<toml::Table>()
            .unwrap();
        let overrides = "array = []\ntable = false\n[scalar]\nnew = true"
            .parse::<toml::Table>()
            .unwrap();
        merge_config_tables(&mut base, overrides);
        assert_eq!(
            base,
            "array = []\ntable = false\n[scalar]\nnew = true"
                .parse::<toml::Table>()
                .unwrap()
        );
    }

    #[test]
    fn config_explain_follows_layer_order_and_aliases() {
        let dir = std::env::temp_dir().join(format!("herdr-config-explain-{}", std::process::id()));
        let entry = dir.join("config.toml");
        let first = dir.join("first.toml");
        let second = dir.join("second.toml");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            &entry,
            "config_file = [\"first.toml\", \"second.toml\"]\n[ui.toast]\ndelivery = \"herdr\"\n",
        )
        .unwrap();
        std::fs::write(
            &first,
            "[ui.toast]\ndelivery = \"terminal\"\n[advanced]\nscrollback_limit_bytes = 111\n",
        )
        .unwrap();
        std::fs::write(
            &second,
            "[ui.toast]\ndelivery = \"system\"\n[advanced]\nscrollback_lines = 222\n",
        )
        .unwrap();

        let explanation = explain_config_key(&entry, "ui.toast.delivery").unwrap();
        assert_eq!(explanation.value, "system");
        assert_eq!(explanation.sources, [second.clone()]);

        for key in [
            "advanced.scrollback_limit_bytes",
            "advanced.scrollback_lines",
        ] {
            let explanation = explain_config_key(&entry, key).unwrap();
            assert_eq!(explanation.value, 222);
            assert_eq!(explanation.sources, [second.clone()]);
        }

        std::fs::write(
            &entry,
            "[keys]\nfullscreen = \"prefix+z\"\n[terminal]\nnew_cwd = \"~/Projects\"\n",
        )
        .unwrap();
        let explanation = explain_config_key(&entry, "keys.zoom").unwrap();
        assert_eq!(explanation.value, "prefix+z");
        assert_eq!(explanation.sources, [entry.clone()]);
        assert_eq!(
            explain_config_key(&entry, "ui.pane_gaps").unwrap().value,
            true
        );
        assert_eq!(
            explain_config_key(&entry, "terminal.new_cwd")
                .unwrap()
                .value,
            "~/Projects"
        );
        assert!(explain_config_key(&entry, "ui..typo").is_err());
        assert!(explain_config_key(&entry, "ui.not_a_setting").is_err());
        assert!(explain_config_key(&entry, "ui.toast").is_err());
        assert!(explain_config_key(&dir.join("missing.toml"), "server.headless_cols").is_ok());

        std::fs::write(
            &entry,
            "[ui.toast]\nenabled = true\n[experimental]\nkitty_graphics = false\n",
        )
        .unwrap();
        let explanation = explain_config_key(&entry, "ui.toast.delivery").unwrap();
        assert_eq!(explanation.value, "herdr");
        assert_eq!(explanation.sources, [entry.clone()]);
        let explanation = explain_config_key(&entry, "terminal.kitty_graphics").unwrap();
        assert_eq!(explanation.value, false);
        assert_eq!(explanation.sources, [entry.clone()]);

        std::fs::write(&entry, "config_file = [\"first.toml\", \"second.toml\"]\n[experimental]\nkitty_graphics = false\n").unwrap();
        std::fs::write(&first, "experimental = []\n").unwrap();
        std::fs::write(&second, "[experimental]\nallow_nested = true\n").unwrap();
        let explanation = explain_config_key(&entry, "terminal.kitty_graphics").unwrap();
        assert_eq!(explanation.value, true);
        assert!(explanation.sources.is_empty());
        assert!(!explanation.invalid_config);

        std::fs::write(&second, "[experimental]\nallow_nested = \"invalid\"\n").unwrap();
        let explanation = explain_config_key(&entry, "terminal.kitty_graphics").unwrap();
        assert_eq!(explanation.value, true);
        assert!(explanation.sources.is_empty());
        assert!(explanation.invalid_config);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn config_loaders_report_unreadable_path() {
        let _guard = crate::config::test_config_env_lock().lock().unwrap();
        let path =
            std::env::temp_dir().join(format!("herdr-config-unreadable-{}", std::process::id()));
        std::fs::create_dir_all(&path).unwrap();
        std::env::set_var(CONFIG_PATH_ENV_VAR, &path);

        let startup = Config::load();
        assert!(startup
            .diagnostics
            .iter()
            .any(|diagnostic| diagnostic.contains("config read error")
                && diagnostic.contains("using defaults")));

        let reload = load_live_config().unwrap_err();
        assert!(reload.iter().any(|diagnostic| {
            diagnostic.contains("config read error")
                && diagnostic.contains("keeping current config")
        }));

        std::env::remove_var(CONFIG_PATH_ENV_VAR);
        let _ = std::fs::remove_dir_all(path);
    }

    #[test]
    fn load_live_config_parses_session_section() {
        let loaded = load_live_config_from_str(
            r#"
[session]
resume_agents_on_restore = true
"#,
        )
        .unwrap();

        assert!(loaded.config.session.resume_agents_on_restore);
        assert!(loaded.diagnostics.is_empty());
        assert!(loaded.invalid_sections.is_empty());
    }

    #[test]
    fn load_live_config_warns_about_unknown_theme_names() {
        let loaded = load_live_config_from_str(
            r#"
[theme]
name = "catppucin"
"#,
        )
        .unwrap();

        assert_eq!(loaded.diagnostics.len(), 1);
        assert!(loaded.diagnostics[0].contains("theme.name = \"catppucin\""));
    }

    #[test]
    fn load_live_config_warns_about_unknown_top_level_sections() {
        let loaded = load_live_config_from_str(
            r#"
[toast]
delivery = "system"

[ui.toast]
delivery = "herdr"
"#,
        )
        .unwrap();

        assert_eq!(
            loaded.diagnostics,
            vec!["unknown config section [toast]; did you mean [ui.toast]? ignoring section"]
        );
        assert!(loaded.invalid_sections.is_empty());
        assert_eq!(
            loaded.config.ui.toast.delivery,
            super::super::ToastDelivery::Herdr
        );
    }

    #[test]
    fn load_live_config_warns_about_unknown_keys_and_applies_known_siblings() {
        let loaded = load_live_config_from_str(
            r##"
plugin = []

[theme.custom]
accentt = "#ffffff"

[advanced]
scrollback_lines = 42

[keys]
fullscreen = "prefix+z"
new_tabb = "prefix+t"

[[keys.command]]
key = "prefix+g"
command = "git status"
descrption = "status"

[ui]
mouse_capture = false
mouse_captur = true
"foo.bar" = true
"foo.?.bar" = false

[ui.toast]
enabled = true
delivry = "system"

[ui.sidebar.agents.rows_by_agent]
claude = [["terminal_title"]]
"##,
        )
        .unwrap();

        assert_eq!(
            loaded.diagnostics,
            vec![
                "unknown config key plugin; ignoring key",
                "unknown config key theme.custom.accentt; ignoring key",
                "unknown config key keys.command.0.descrption; ignoring key",
                "unknown config key keys.new_tabb; ignoring key",
                "unknown config key ui.\"foo.?.bar\"; ignoring key",
                "unknown config key ui.\"foo.bar\"; ignoring key",
                "unknown config key ui.mouse_captur; ignoring key",
                "unknown config key ui.toast.delivry; ignoring key",
            ]
        );
        assert!(loaded.invalid_sections.is_empty());
        assert_eq!(loaded.config.advanced.scrollback_limit_bytes, 42);
        assert!(!loaded.config.ui.mouse_capture);
        assert_eq!(
            loaded.config.ui.toast.delivery,
            super::super::ToastDelivery::Herdr
        );
        assert!(loaded
            .config
            .keybinds()
            .zoom
            .bindings
            .iter()
            .any(|binding| binding.label == "prefix+z"));
    }

    #[test]
    fn load_live_config_accepts_legacy_agent_panel_scope_without_warning() {
        let loaded = load_live_config_from_str(
            r#"
[ui]
agent_panel_scope = "current"
agent_panel_sort = "priority"
"#,
        )
        .unwrap();

        assert!(loaded.diagnostics.is_empty());
        assert!(loaded.invalid_sections.is_empty());
        assert_eq!(
            loaded.config.ui.agent_panel_sort,
            super::super::AgentPanelSortConfig::Priority
        );
    }

    #[test]
    fn load_live_config_discards_ignored_keys_from_an_invalid_section() {
        let loaded = load_live_config_from_str(
            r#"
[ui]
mouse_capture = "yes"
mouse_captur = true
"#,
        )
        .unwrap();

        assert_eq!(loaded.diagnostics.len(), 1);
        assert!(loaded.diagnostics[0].contains("invalid ui config"));
        assert!(!loaded.diagnostics[0].starts_with("unknown config key"));
        assert_eq!(loaded.invalid_sections, vec!["ui"]);
    }

    #[test]
    fn startup_config_accepts_legacy_agent_panel_scope_without_warning() {
        let _guard = crate::config::test_config_env_lock().lock().unwrap();
        let path = std::env::temp_dir().join(format!(
            "herdr-config-legacy-agent-panel-scope-{}.toml",
            std::process::id()
        ));
        std::fs::write(&path, "[ui]\nagent_panel_scope = \"all\"\n").unwrap();
        std::env::set_var(CONFIG_PATH_ENV_VAR, &path);

        let loaded = Config::load();

        std::env::remove_var(CONFIG_PATH_ENV_VAR);
        let _ = std::fs::remove_file(path);

        assert!(loaded.diagnostics.is_empty(), "{:?}", loaded.diagnostics);
    }

    #[test]
    fn startup_config_load_warns_about_unknown_top_level_sections() {
        let _guard = crate::config::test_config_env_lock().lock().unwrap();
        let path = std::env::temp_dir().join(format!(
            "herdr-config-unknown-section-{}.toml",
            std::process::id()
        ));
        std::fs::write(
            &path,
            r#"
[[plugin]]
id = "example"

[ui.toast]
delivery = "system"
"#,
        )
        .unwrap();
        std::env::set_var(CONFIG_PATH_ENV_VAR, &path);

        let loaded = Config::load();

        assert_eq!(
            loaded.diagnostics,
            vec!["unknown config section [[plugin]]; ignoring section"]
        );
        assert_eq!(
            loaded.config.ui.toast.delivery,
            super::super::ToastDelivery::System
        );

        std::env::remove_var(CONFIG_PATH_ENV_VAR);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn remove_keybinding_config_sections_removes_keys_tables_only() {
        let content = r#"onboarding = false

[theme]
name = "catppuccin"

[keys]
prefix = "ctrl+a"
new_tab = "c"

[[keys.command]]
key = "g"
command = "lazygit"

[keys.indexed]
tabs = "ctrl"

[ui]
mouse_capture = false
"#;

        let (updated, removed) = remove_keybinding_config_sections(content);

        assert!(removed);
        assert!(updated.contains("onboarding = false"));
        assert!(updated.contains("[theme]\nname = \"catppuccin\""));
        assert!(updated.contains("[ui]\nmouse_capture = false"));
        assert!(!updated.contains("[keys]"));
        assert!(!updated.contains("[[keys.command]]"));
        assert!(!updated.contains("[keys.indexed]"));
        assert!(toml::from_str::<toml::Value>(&updated).is_ok());
    }

    #[test]
    fn remove_keybinding_config_sections_reports_noop_without_keys() {
        let content = "[ui]\nmouse_capture = true\n";
        let (updated, removed) = remove_keybinding_config_sections(content);
        assert!(!removed);
        assert_eq!(updated, content);
    }

    #[test]
    fn normalize_utf8_bom_removes_a_leading_bom() {
        let content = "\u{feff}onboarding = false\n[terminal]\n";
        assert_eq!(
            normalize_utf8_bom(content),
            "onboarding = false\n[terminal]\n"
        );
    }

    #[test]
    fn normalize_utf8_bom_recovers_from_a_displaced_mid_file_bom() {
        let content = "onboarding = false\n\u{feff}[terminal]\ndefault_shell = \"pwsh.exe\"\n";
        let normalized = normalize_utf8_bom(content);
        assert_eq!(
            normalized,
            "onboarding = false\n[terminal]\ndefault_shell = \"pwsh.exe\"\n"
        );
        assert!(normalized.parse::<toml::Value>().is_ok());
    }

    #[test]
    fn normalize_utf8_bom_preserves_boms_in_multiline_basic_strings() {
        let content = "[theme]\nname = \"\"\"\nfirst\n\u{feff}second\n\"\"\"\n";
        assert!(content.parse::<toml::Value>().is_ok());
        assert_eq!(normalize_utf8_bom(content), content);
    }

    #[test]
    fn normalize_utf8_bom_preserves_boms_in_multiline_literal_strings() {
        let content = "[theme]\nname = '''\nfirst\n\u{feff}second\n'''\n";
        assert!(content.parse::<toml::Value>().is_ok());
        assert_eq!(normalize_utf8_bom(content), content);
    }

    #[test]
    fn normalize_utf8_bom_preserves_string_boms_despite_other_errors() {
        let content = "[theme]\nname = \"\"\"\nfirst\n\u{feff}second\n\"\"\"\nbroken = \n";
        assert!(content.parse::<toml::Value>().is_err());
        assert_eq!(normalize_utf8_bom(content), content);
    }

    #[test]
    fn config_load_recovers_from_a_mid_file_bom() {
        let _guard = crate::config::test_config_env_lock().lock().unwrap();
        let path = std::env::temp_dir().join(format!(
            "herdr-config-mid-file-bom-{}.toml",
            std::process::id()
        ));
        std::fs::write(
            &path,
            b"onboarding = false\n\xEF\xBB\xBF[terminal]\ndefault_shell = \"pwsh.exe\"\n",
        )
        .unwrap();
        std::env::set_var(CONFIG_PATH_ENV_VAR, &path);

        let loaded = Config::load();

        std::env::remove_var(CONFIG_PATH_ENV_VAR);
        let _ = std::fs::remove_file(path);

        assert!(loaded.diagnostics.is_empty(), "{:?}", loaded.diagnostics);
        assert_eq!(loaded.config.terminal.default_shell, "pwsh.exe");
    }
}
