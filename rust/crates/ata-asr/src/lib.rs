pub mod doubao;
pub mod mimo;
pub mod openai_realtime;
pub mod openai_whisper;
pub mod util;

use std::collections::BTreeMap;
use std::sync::Arc;

use ata_core::{AsrClient, AsrCommon, AsrError, AsrRegistry, ProviderMeta};

pub use util::{encode_wav_16k_mono_s16le, resample_16k_to_24k_s16le};

type ProviderFactory =
    fn(AsrCommon, BTreeMap<String, String>) -> Result<Arc<dyn AsrClient>, AsrError>;

struct ProviderEntry {
    meta: ProviderMeta,
    factory: ProviderFactory,
}

pub struct BuiltinAsrRegistry {
    entries: BTreeMap<String, ProviderEntry>,
}

impl BuiltinAsrRegistry {
    pub fn new() -> Self {
        let mut entries = BTreeMap::new();
        entries.insert(
            "doubao".to_string(),
            ProviderEntry {
                meta: doubao::meta(),
                factory: doubao::create,
            },
        );
        entries.insert(
            "openai-realtime".to_string(),
            ProviderEntry {
                meta: openai_realtime::meta(),
                factory: openai_realtime::create,
            },
        );
        entries.insert(
            "openai-whisper".to_string(),
            ProviderEntry {
                meta: openai_whisper::meta(),
                factory: openai_whisper::create,
            },
        );
        entries.insert(
            "xiaomi-mimo-asr".to_string(),
            ProviderEntry {
                meta: mimo::meta(),
                factory: mimo::create,
            },
        );
        entries.insert(
            "xiaomi-mimo-asr-TokenPlan".to_string(),
            ProviderEntry {
                meta: mimo::token_plan_meta(),
                factory: mimo::create_token_plan,
            },
        );
        Self { entries }
    }
}

impl Default for BuiltinAsrRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl AsrRegistry for BuiltinAsrRegistry {
    fn provider_types(&self) -> Vec<String> {
        self.entries.keys().cloned().collect()
    }

    fn all_meta(&self) -> BTreeMap<String, ProviderMeta> {
        self.entries
            .iter()
            .map(|(k, v)| (k.clone(), v.meta.clone()))
            .collect()
    }

    fn create(
        &self,
        provider_type: &str,
        common: AsrCommon,
        cfg: BTreeMap<String, String>,
    ) -> Result<Arc<dyn AsrClient>, AsrError> {
        let entry = self
            .entries
            .get(provider_type)
            .ok_or_else(|| AsrError::UnknownProvider(provider_type.to_string()))?;
        (entry.factory)(common, cfg)
    }
}
