pub mod doubao;
pub mod mimo;
pub mod openai_realtime;
pub mod openai_whisper;
pub mod util;
pub mod xfyun_common;
pub mod xfyun_iat;
pub mod xfyun_lfasr;
pub mod xfyun_rtasr;
pub mod xfyun_rtasr_std;
pub mod xfyun_spark;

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
        let all: [(&str, ProviderMeta, ProviderFactory); 12] = [
            ("doubao", doubao::meta(), doubao::create),
            (
                "openai-realtime",
                openai_realtime::meta(),
                openai_realtime::create,
            ),
            (
                "openai-whisper",
                openai_whisper::meta(),
                openai_whisper::create,
            ),
            ("xfyun-iat", xfyun_iat::meta(), xfyun_iat::create),
            (
                "xfyun-lfasr",
                xfyun_lfasr::meta_standard(),
                xfyun_lfasr::create_standard,
            ),
            (
                "xfyun-lfasr-fast",
                xfyun_lfasr::meta_fast(),
                xfyun_lfasr::create_fast,
            ),
            (
                "xfyun-lfasr-llm",
                xfyun_lfasr::meta_llm(),
                xfyun_lfasr::create_llm,
            ),
            ("xfyun-rtasr", xfyun_rtasr::meta(), xfyun_rtasr::create),
            (
                "xfyun-rtasr-std",
                xfyun_rtasr_std::meta(),
                xfyun_rtasr_std::create,
            ),
            ("xfyun-spark", xfyun_spark::meta(), xfyun_spark::create),
            ("xiaomi-mimo-asr", mimo::meta(), mimo::create),
            (
                "xiaomi-mimo-asr-TokenPlan",
                mimo::token_plan_meta(),
                mimo::create_token_plan,
            ),
        ];
        for (id, meta, factory) in all {
            entries.insert(id.to_string(), ProviderEntry { meta, factory });
        }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_registry_exposes_all_12_provider_types() {
        let reg = BuiltinAsrRegistry::new();
        let types = reg.provider_types();
        let expected = vec![
            "doubao",
            "openai-realtime",
            "openai-whisper",
            "xfyun-iat",
            "xfyun-lfasr",
            "xfyun-lfasr-fast",
            "xfyun-lfasr-llm",
            "xfyun-rtasr",
            "xfyun-rtasr-std",
            "xfyun-spark",
            "xiaomi-mimo-asr",
            "xiaomi-mimo-asr-TokenPlan",
        ];
        assert_eq!(types, expected);
        let metas = reg.all_meta();
        assert_eq!(metas.len(), 12);
        for id in expected {
            let m = metas.get(id).unwrap();
            assert!(!m.display_name.is_empty(), "empty display_name for {id}");
            assert!(!m.fields.is_empty(), "empty fields for {id}");
        }
    }
}
