pub mod custom_command;
pub mod doubao;
pub mod mimo;
pub mod openai_audio;
pub mod openai_realtime;
pub mod util;
pub mod wav;

use std::collections::BTreeMap;
use std::sync::Arc;

use ata_core::{AsrClient, AsrCommon, AsrError, AsrProviderConfig, AsrRegistry, ProviderMeta};

pub async fn test_provider_connection(
    provider: &AsrProviderConfig,
) -> Result<String, AsrError> {
    let ptype = provider.provider_type.trim();
    let cfg = provider.to_cfg_map();
    match ptype {
        "doubao" => {
            let report = doubao::test_doubao_connection(
                &provider.app_key,
                &provider.access_key,
                &provider.api_key,
                &provider.resource_id,
            )
            .await?;
            let log_suffix = report
                .log_id
                .as_deref()
                .map(|id| format!("，LogID：{id}"))
                .unwrap_or_default();
            Ok(format!(
                "连接成功 ({} ms，{}，{}{log_suffix})",
                report.latency_ms, report.auth_mode, report.resource_id
            ))
        }
        "moss" | "openai-whisper" => {
            openai_audio::test_openai_audio_connection(ptype, &cfg).await
        }
        "xiaomi-mimo-asr" | "xiaomi-mimo-asr-TokenPlan" => {
            mimo::test_mimo_connection(ptype, &cfg).await
        }
        "openai-realtime" => openai_realtime::test_openai_realtime_connection(&cfg).await,
        "custom-command" => custom_command::test_custom_command_connection(&cfg).await,
        other => Err(AsrError::UnknownProvider(other.to_string())),
    }
}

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
            "moss".to_string(),
            ProviderEntry {
                meta: openai_audio::meta_moss(),
                factory: openai_audio::create_moss,
            },
        );
        entries.insert(
            "xiaomi-mimo-asr".to_string(),
            ProviderEntry {
                meta: mimo::meta_mimo(),
                factory: mimo::create_mimo,
            },
        );
        entries.insert(
            "xiaomi-mimo-asr-TokenPlan".to_string(),
            ProviderEntry {
                meta: mimo::meta_mimo_token_plan(),
                factory: mimo::create_mimo_token_plan,
            },
        );
        entries.insert(
            "openai-whisper".to_string(),
            ProviderEntry {
                meta: openai_audio::meta_openai_whisper(),
                factory: openai_audio::create_openai_whisper,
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
            "custom-command".to_string(),
            ProviderEntry {
                meta: custom_command::meta(),
                factory: custom_command::create,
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
    fn builtin_registry_exposes_all_seven_providers_and_metadata() {
        let registry = BuiltinAsrRegistry::new();
        let expected = vec![
            "custom-command",
            "doubao",
            "moss",
            "openai-realtime",
            "openai-whisper",
            "xiaomi-mimo-asr",
            "xiaomi-mimo-asr-TokenPlan",
        ];
        assert_eq!(registry.provider_types(), expected);

        let metas = registry.all_meta();
        assert_eq!(metas.len(), 7);
        for provider in &expected {
            let meta = metas
                .get(*provider)
                .unwrap_or_else(|| panic!("missing metadata for {provider}"));
            assert!(
                !meta.display_name.trim().is_empty(),
                "{provider} display_name must not be empty"
            );
            assert!(
                !meta.fields.is_empty(),
                "{provider} fields must not be empty"
            );
            // Enforce zero emojis in ProviderMeta strings.
            let check_no_emoji = |s: &str, label: &str| {
                assert!(
                    !s.chars().any(|c| {
                        matches!(
                            c as u32,
                            0x1F300..=0x1FAFF | 0x2600..=0x27BF | 0xFE0F
                        )
                    }),
                    "{provider} {label} must not contain emoji: {s:?}"
                );
            };
            check_no_emoji(&meta.display_name, "display_name");
            check_no_emoji(&meta.verification_badge, "verification_badge");
            check_no_emoji(&meta.console_url, "console_url");
            for field in &meta.fields {
                check_no_emoji(&field.label, "field.label");
                check_no_emoji(&field.help, "field.help");
            }
        }

        assert!(metas["doubao"].is_streaming);
        assert!(metas["openai-realtime"].is_streaming);
        assert!(!metas["moss"].is_streaming);
        assert!(!metas["openai-whisper"].is_streaming);
        assert!(!metas["xiaomi-mimo-asr"].is_streaming);
        assert!(!metas["xiaomi-mimo-asr-TokenPlan"].is_streaming);
        assert!(!metas["custom-command"].is_streaming);

        use ata_core::ProviderCategory;
        assert_eq!(metas["doubao"].category, ProviderCategory::Streaming);
        assert_eq!(
            metas["openai-realtime"].category,
            ProviderCategory::Streaming
        );
        assert_eq!(metas["moss"].category, ProviderCategory::ChinaCloud);
        assert_eq!(
            metas["xiaomi-mimo-asr"].category,
            ProviderCategory::ChinaCloud
        );
        assert_eq!(
            metas["xiaomi-mimo-asr-TokenPlan"].category,
            ProviderCategory::ChinaCloud
        );
        assert_eq!(
            metas["openai-whisper"].category,
            ProviderCategory::GlobalCloud
        );
        assert_eq!(
            metas["custom-command"].category,
            ProviderCategory::LocalAndCustom
        );

        assert_eq!(
            metas["doubao"].console_url,
            "https://console.volcengine.com/speech/service/8"
        );
        assert_eq!(metas["moss"].console_url, "https://platform.moss.cn");
        assert_eq!(
            metas["xiaomi-mimo-asr"].console_url,
            "https://platform.xiaomimimo.com/console"
        );
        assert_eq!(
            metas["xiaomi-mimo-asr-TokenPlan"].console_url,
            "https://platform.xiaomimimo.com/console"
        );
        assert_eq!(
            metas["openai-whisper"].console_url,
            "https://platform.openai.com/api-keys"
        );
        assert_eq!(
            metas["openai-realtime"].console_url,
            "https://platform.openai.com/api-keys"
        );
        assert_eq!(metas["custom-command"].console_url, "");

        let doubao_fields: Vec<&str> = metas["doubao"]
            .fields
            .iter()
            .map(|f| f.key.as_str())
            .collect();
        assert_eq!(
            doubao_fields,
            vec!["app_key", "access_key", "api_key", "resource_id"]
        );

        let cc_fields: Vec<&str> = metas["custom-command"]
            .fields
            .iter()
            .map(|f| f.key.as_str())
            .collect();
        assert_eq!(
            cc_fields,
            vec!["command", "mode", "api_key", "timeout_ms", "extra_env"]
        );

        let err = match registry.create("nonexistent-asr", AsrCommon::default(), BTreeMap::new()) {
            Ok(_) => panic!("expected UnknownProvider error for nonexistent-asr"),
            Err(err) => err,
        };
        assert!(
            matches!(err, AsrError::UnknownProvider(ref p) if p == "nonexistent-asr"),
            "expected AsrError::UnknownProvider(\"nonexistent-asr\"), got {err:?}"
        );
    }

    #[tokio::test]
    async fn test_provider_connection_dispatches_and_rejects_unknown() {
        let unknown = AsrProviderConfig {
            provider_type: "not-a-provider".to_string(),
            ..Default::default()
        };
        let err = test_provider_connection(&unknown)
            .await
            .expect_err("unknown provider must fail");
        assert!(
            matches!(err, AsrError::UnknownProvider(ref p) if p == "not-a-provider"),
            "expected UnknownProvider(\"not-a-provider\"), got {err:?}"
        );

        // Missing command surfaces Config error (confirming custom-command dispatch).
        let cc = AsrProviderConfig {
            provider_type: "custom-command".to_string(),
            command: "\"/unclosed".to_string(),
            ..Default::default()
        };
        let err = test_provider_connection(&cc)
            .await
            .expect_err("invalid command must fail");
        assert!(
            matches!(err, AsrError::Config(_)),
            "expected Config error, got {err:?}"
        );
    }
}
