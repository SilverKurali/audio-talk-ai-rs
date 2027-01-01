pub mod doubao;
pub mod mimo;
pub mod openai_audio;
pub mod openai_realtime;
pub mod util;
pub mod wav;

use std::collections::BTreeMap;
use std::sync::Arc;

use ata_core::{AsrClient, AsrCommon, AsrError, AsrRegistry, ProviderMeta};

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
    fn builtin_registry_exposes_only_doubao_provider() {
        let registry = BuiltinAsrRegistry::new();
        assert_eq!(registry.provider_types(), vec!["doubao"]);

        let metas = registry.all_meta();
        assert_eq!(metas.len(), 1);

        let doubao_meta = metas.get("doubao").expect("missing doubao metadata");
        assert!(!doubao_meta.display_name.is_empty());
        let field_keys: Vec<&str> = doubao_meta
            .fields
            .iter()
            .map(|f| f.key.as_str())
            .collect();
        assert_eq!(
            field_keys,
            vec!["app_key", "access_key", "api_key", "resource_id"]
        );

        let err = match registry.create("openai-whisper", AsrCommon::default(), BTreeMap::new()) {
            Ok(_) => panic!("expected UnknownProvider error for openai-whisper"),
            Err(err) => err,
        };
        assert!(
            matches!(err, AsrError::UnknownProvider(ref p) if p == "openai-whisper"),
            "expected AsrError::UnknownProvider(\"openai-whisper\"), got {err:?}"
        );
    }
}
