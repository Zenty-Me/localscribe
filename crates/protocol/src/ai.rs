use std::path::PathBuf;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AiProviderProtocol {
    OpenaiCompatible,
    Anthropic,
    Gemini,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AiNoteTemplate {
    #[default]
    Auto,
    General,
    TechVideo,
    Meeting,
    Interview,
}

impl AiNoteTemplate {
    pub fn as_str(&self) -> &'static str {
        match self {
            AiNoteTemplate::Auto => "auto",
            AiNoteTemplate::General => "general",
            AiNoteTemplate::TechVideo => "tech_video",
            AiNoteTemplate::Meeting => "meeting",
            AiNoteTemplate::Interview => "interview",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct AiProviderProfile {
    pub id: String,
    pub name: String,
    pub protocol: AiProviderProtocol,
    pub base_url: String,
    pub api_key: String,
    pub model: String,
    #[serde(default = "default_temperature")]
    pub temperature: f32,
}

fn default_temperature() -> f32 {
    0.3
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ImageProviderProtocol {
    MagpieCli,
    OpenaiCompatible,
    Gemini,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct ImageGenConfig {
    #[serde(default = "default_true")]
    pub enabled: bool,
    pub protocol: ImageProviderProtocol,
    #[serde(default)]
    pub base_url: String,
    #[serde(default)]
    pub api_key: String,
    #[serde(default)]
    pub model: String,
    #[serde(default = "default_image_size")]
    pub size: String,
}

fn default_true() -> bool {
    true
}

fn default_image_size() -> String {
    "16:9".to_string()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct NoteVisualOptions {
    #[serde(default = "default_true")]
    pub include_keyframes: bool,
    #[serde(default = "default_true")]
    pub include_mermaid: bool,
    #[serde(default)]
    pub include_ai_images: bool,
    #[serde(default = "default_max_keyframes")]
    pub max_keyframes: u32,
    #[serde(default = "default_max_ai_images")]
    pub max_ai_images: u32,
}

fn default_max_keyframes() -> u32 {
    4
}

fn default_max_ai_images() -> u32 {
    2
}

impl Default for NoteVisualOptions {
    fn default() -> Self {
        Self {
            include_keyframes: true,
            include_mermaid: true,
            include_ai_images: false,
            max_keyframes: default_max_keyframes(),
            max_ai_images: default_max_ai_images(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct ImportedSegmentInput {
    pub start_ms: u64,
    pub end_ms: u64,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportVideoSessionRequest {
    pub session_id: String,
    pub title: String,
    pub source_url: String,
    pub source_platform: String,
    pub model_id: String,
    pub model_version: String,
    pub precision: crate::Precision,
    pub backend: crate::InferenceBackend,
    pub segments: Vec<ImportedSegmentInput>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct VideoToolsStatus {
    pub yt_dlp_path: Option<String>,
    pub ffmpeg_path: Option<String>,
    pub magpie_path: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum VideoImportEvent {
    Started {
        job_id: String,
        url: String,
    },
    Progress {
        job_id: String,
        stage: String,
        message: String,
        percent: Option<u8>,
    },
    Completed {
        job_id: String,
        session: crate::SessionRow,
        used_subtitles: bool,
    },
    Cancelled {
        job_id: String,
    },
    Error {
        job_id: String,
        error: crate::AppError,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct AssetCaptureResult {
    pub asset_url: String,
    pub local_path: String,
    pub caption: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct AiConfig {
    pub active_profile_id: Option<String>,
    #[serde(default)]
    pub default_template: AiNoteTemplate,
    #[serde(default = "default_auto_rename_unnamed")]
    pub auto_rename_unnamed: bool,
    pub profiles: Vec<AiProviderProfile>,
    #[serde(default)]
    pub image_gen: Option<ImageGenConfig>,
}

fn default_auto_rename_unnamed() -> bool {
    true
}

impl Default for AiConfig {
    fn default() -> Self {
        Self {
            active_profile_id: None,
            default_template: AiNoteTemplate::Auto,
            auto_rename_unnamed: true,
            profiles: Vec::new(),
            image_gen: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct AiConnectionTestResult {
    pub ok: bool,
    pub latency_ms: u64,
    pub model: String,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct NoteActionItem {
    pub text: String,
    #[serde(default)]
    pub owner: Option<String>,
    #[serde(default)]
    pub done: bool,
    #[serde(default)]
    pub timestamp_ms: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct NoteTermItem {
    pub term: String,
    pub definition: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct NoteStructuredMeta {
    #[serde(default)]
    pub scene: Option<String>,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub highlights: Vec<String>,
    #[serde(default)]
    pub action_items: Vec<NoteActionItem>,
    #[serde(default)]
    pub terms: Vec<NoteTermItem>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct SessionNoteRow {
    pub note_id: String,
    pub session_id: String,
    pub template: AiNoteTemplate,
    pub provider_id: String,
    pub model: String,
    pub title: String,
    pub summary: String,
    pub markdown: String,
    #[serde(default)]
    pub structured: Option<NoteStructuredMeta>,
    #[serde(default)]
    pub custom_instruction: Option<String>,
    #[serde(with = "crate::seq_serde")]
    pub source_last_seq: u64,
    pub created_utc: String,
    pub updated_utc: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SaveNoteRequest {
    pub note_id: String,
    pub session_id: String,
    pub template: AiNoteTemplate,
    pub provider_id: String,
    pub model: String,
    pub title: String,
    pub summary: String,
    pub markdown: String,
    pub structured: Option<NoteStructuredMeta>,
    pub custom_instruction: Option<String>,
    pub source_last_seq: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateNoteRequest {
    pub note_id: String,
    pub title: Option<String>,
    pub summary: Option<String>,
    pub markdown: String,
    pub structured: Option<NoteStructuredMeta>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExportNoteRequest {
    pub note_id: String,
    pub target_path: PathBuf,
    pub overwrite_confirmed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AiNoteStreamEvent {
    Started {
        job_id: String,
        session_id: String,
        model: String,
        template: AiNoteTemplate,
    },
    Chunk {
        job_id: String,
        delta: String,
    },
    Progress {
        job_id: String,
        message: String,
    },
    Completed {
        job_id: String,
        note: SessionNoteRow,
    },
    Cancelled {
        job_id: String,
    },
    Error {
        job_id: String,
        error: crate::AppError,
    },
}
