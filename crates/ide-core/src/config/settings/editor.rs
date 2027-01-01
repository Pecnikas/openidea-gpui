//! Settings › Editor: the editor itself, and what file names mean.

use super::*;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(default, rename_all = "camelCase")]
pub struct EditorSettings {
    pub font_family: String,
    pub font_size: f32,
    /// Largest document (in MiB) eligible for syntax analysis and language-server features.
    #[serde(deserialize_with = "code_insight_limit_mb")]
    #[specta(type = u8)]
    pub max_code_insight_file_size_mb: u8,
    pub line_height: f32,
    /// Line height as a multiple of the font's own height, as in IntelliJ IDEA; it follows the font, its size and the
    /// editor zoom. `0`: the usual distance for the font size.
    pub line_spacing: f32,
    pub tab_size: u32,
    pub insert_spaces: bool,
    pub soft_wrap: bool,
    pub show_whitespace: bool,
    pub inlay_hints: bool,
    pub sticky_scroll: bool,
    pub format_on_save: bool,
    /// Editor colour scheme id; `theme-default` follows the IDE theme.
    pub color_scheme: String,
    /// Imported editor schemes, stored in user settings.
    pub custom_schemes: BTreeMap<String, CustomColorScheme>,
    /// Color Scheme edits: scheme id → attribute id → override.
    pub color_overrides: BTreeMap<String, BTreeMap<String, TextAttributesOverride>>,
    /// Color Scheme › Language Defaults › Semantic highlighting: local variables and
    /// parameters get a colour derived from their name (IDEA's rainbow identifiers).
    pub semantic_highlighting: bool,
    /// Color Scheme › Language Defaults › Dim inactive preprocessor code: grey out the
    /// `#if`/`#ifdef` branches clangd reports as inactive (C and C++).
    pub dim_inactive_code: bool,
    /// Docstring markup format whose tags and keywords the Python editor highlights
    /// (`plain`, `rest`, `epytext`, `google`, `numpy`).
    pub docstring_format: String,
    /// Settings › Python › Docstrings › Insert type placeholders in the documentation comment
    /// stub: write the signature's parameter and return annotations into the docstring stub.
    /// Off by default: the annotation in the signature already says the type.
    pub docstring_type_placeholders: bool,
    /// Color Scheme › Language Defaults › Rainbow brackets: `()`, `[]`, `{}` coloured by depth.
    pub rainbow_brackets: bool,
    /// The bracket kinds rainbow brackets colour.
    pub rainbow_bracket_kinds: RainbowBracketKinds,
    /// Colours the rainbow bracket depth cycles through (2–5).
    pub rainbow_bracket_colors: u32,
    pub ligatures: bool,
    /// Editor › Font and Tools › Terminal › Font: the font pickers list only monospaced fonts.
    pub only_monospaced_fonts: bool,
    /// Fallback font for glyphs the main font lacks; empty = none.
    pub fallback_font: String,
    /// Typography Settings › Main font weight (CSS 100–900), as IDEA.
    pub font_weight: u16,
    /// Typography Settings › Bold font weight: wherever the editor renders bold.
    pub bold_font_weight: u16,
    pub general: EditorGeneralSettings,
    pub appearance: EditorAppearanceSettings,
    pub breadcrumbs: BreadcrumbsSettings,
    pub completion: CompletionSettings,
    pub auto_import: AutoImportSettings,
    pub folding: FoldingSettings,
    pub tabs: EditorTabsSettings,
    pub smart_keys: SmartKeysSettings,
    pub code_editing: CodeEditingSettings,
    pub inlay: InlayHintsSettings,
    pub inline_completion: InlineCompletionSettings,
    /// Gutter icon groups turned off (`run`, `breakpoints`, `bookmarks`, `vcs`, `blame`).
    pub gutter_icons_disabled: Vec<String>,
    pub show_gutter_icons: bool,
    pub code_style: CodeStyleSettings,
    pub encodings: EncodingSettings,
}

pub const DEFAULT_CODE_INSIGHT_LIMIT_MB: u8 = 5;

pub const MAX_CODE_INSIGHT_LIMIT_MB: u8 = 50;

fn code_insight_limit_mb<'de, D: serde::Deserializer<'de>>(d: D) -> Result<u8, D::Error> {
    Ok(serde_json::Value::deserialize(d)?
        .as_u64()
        .and_then(|n| u8::try_from(n).ok())
        .filter(|n| (1..=MAX_CODE_INSIGHT_LIMIT_MB).contains(n))
        .unwrap_or(DEFAULT_CODE_INSIGHT_LIMIT_MB))
}

impl Default for EditorSettings {
    fn default() -> Self {
        Self {
            font_family: "JetBrains Mono".into(),
            font_size: 13.0,
            max_code_insight_file_size_mb: DEFAULT_CODE_INSIGHT_LIMIT_MB,
            line_height: 22.0,
            line_spacing: 0.0,
            tab_size: 4,
            insert_spaces: true,
            soft_wrap: true,
            show_whitespace: false,
            inlay_hints: true,
            sticky_scroll: true,
            format_on_save: false,
            color_scheme: "theme-default".into(),
            color_overrides: BTreeMap::new(),
            custom_schemes: BTreeMap::new(),
            semantic_highlighting: false,
            dim_inactive_code: true,
            docstring_format: "rest".into(),
            docstring_type_placeholders: false,
            rainbow_brackets: false,
            rainbow_bracket_kinds: RainbowBracketKinds::default(),
            rainbow_bracket_colors: 3,
            ligatures: false,
            only_monospaced_fonts: true,
            fallback_font: String::new(),
            font_weight: 400,
            bold_font_weight: 700,
            general: EditorGeneralSettings::default(),
            appearance: EditorAppearanceSettings::default(),
            breadcrumbs: BreadcrumbsSettings::default(),
            completion: CompletionSettings::default(),
            auto_import: AutoImportSettings::default(),
            folding: FoldingSettings::default(),
            tabs: EditorTabsSettings::default(),
            smart_keys: SmartKeysSettings::default(),
            code_editing: CodeEditingSettings::default(),
            inlay: InlayHintsSettings::default(),
            inline_completion: InlineCompletionSettings::default(),
            gutter_icons_disabled: Vec::new(),
            show_gutter_icons: true,
            code_style: CodeStyleSettings::default(),
            encodings: EncodingSettings::default(),
        }
    }
}

/// Color Scheme › Language Defaults › Rainbow brackets: which delimiters are coloured.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(default, rename_all = "camelCase")]
pub struct RainbowBracketKinds {
    pub round: bool,
    pub square: bool,
    pub curly: bool,
    /// Type argument / parameter delimiters and markup tags, where the syntax tree marks them.
    pub angle: bool,
}

impl Default for RainbowBracketKinds {
    fn default() -> Self {
        Self { round: true, square: true, curly: true, angle: false }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(default, rename_all = "camelCase")]
pub struct FileSettings {
    /// Save on focus loss / tab switch, like IDEA.
    pub auto_save: bool,
    /// Re-check open files against disk when the IDE window gains focus.
    pub sync_on_focus: bool,
    pub exclude: Vec<String>,
    /// Ignored Files and Folders: name patterns hidden everywhere; see [`crate::ignored`].
    pub ignored_names: Vec<String>,
    pub trim_trailing_whitespace: bool,
    pub ensure_final_newline: bool,
    /// Local History keeps changes from this many working days (days with changes), like IDEA.
    pub local_history_days: u32,
    /// Upper bound for a project's Local History in MB; the oldest revisions go first.
    pub local_history_max_mb: u32,
    /// File Types › Recognized File Types: the user's changes, by language id.
    pub file_types: BTreeMap<String, FileTypeAssociation>,
    /// File types the user defined, by language id; their patterns are in `file_types`.
    pub custom_file_types: BTreeMap<String, CustomFileType>,
    /// Override File Type: file (project-relative and `/`-separated, or absolute) → language id.
    pub file_type_overrides: BTreeMap<String, String>,
    /// File Types › Files opened in associated applications: file-name patterns
    /// (`*.xlsx`) opened with the system application instead of an editor.
    pub associated_applications: Vec<String>,
    /// Compose detection choices, keyed by project-relative file path.
    pub compose_file_overrides: BTreeMap<String, ComposeFileOverride>,
    /// YAML schema picked for a file, keyed by its project-relative path.
    pub schema_overrides: BTreeMap<String, String>,
}

impl Default for FileSettings {
    fn default() -> Self {
        Self {
            auto_save: true,
            sync_on_focus: true,
            exclude: vec!["**/.git".into(), "**/node_modules".into(), "**/target".into()],
            ignored_names: crate::ignored::DEFAULT_IGNORED_NAMES.iter().map(|s| (*s).into()).collect(),
            trim_trailing_whitespace: true,
            ensure_final_newline: true,
            local_history_days: 5,
            local_history_max_mb: 512,
            file_types: BTreeMap::new(),
            custom_file_types: BTreeMap::new(),
            file_type_overrides: BTreeMap::new(),
            associated_applications: vec![
                "*.xlsx".into(),
                "*.xls".into(),
                "*.docx".into(),
                "*.doc".into(),
                "*.pptx".into(),
                "*.ppt".into(),
                "*.pdf".into(),
            ],
            compose_file_overrides: BTreeMap::new(),
            schema_overrides: BTreeMap::new(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum ComposeFileOverride {
    Kept,
    Excluded,
}

/// One language's file name and hashbang patterns on top of its definition.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(default, rename_all = "camelCase")]
pub struct FileTypeAssociation {
    /// Added file name patterns: `*.foo`, `Jenkinsfile`, `Dockerfile.*` (`*` and `?` wildcards).
    pub patterns: Vec<String>,
    /// Patterns of the definition (`*.ext`, file names) the user removed.
    pub removed_patterns: Vec<String>,
    /// Interpreters run by a `#!` first line, e.g. `node` for `#!/usr/bin/env node`.
    pub hashbangs: Vec<String>,
}

/// A user-defined file type: highlighting by words and comment delimiters, without a language server.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(default, rename_all = "camelCase")]
pub struct CustomFileType {
    pub name: String,
    pub line_comment: String,
    /// Block comments need both delimiters.
    pub block_comment_start: String,
    pub block_comment_end: String,
    /// Up to four keyword groups, each with its own colour.
    pub keywords: Vec<Vec<String>>,
    pub ignore_case: bool,
}
