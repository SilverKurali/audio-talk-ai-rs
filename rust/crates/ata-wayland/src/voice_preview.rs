use std::sync::Arc;
use std::time::Duration;

use ata_core::voice_clip::{Draft, PreviewOptions};
use koe_copylite_core::{BRIDGE_INTERFACE, BRIDGE_OBJECT_PATH, ClipboardContent, ClipboardStore};

pub(super) async fn current_project() -> zbus::Result<(String, String)> {
    let bus = zbus::Connection::session().await?;
    let reply = bus
        .call_method(
            Some("org.gnome.Shell"),
            BRIDGE_OBJECT_PATH,
            Some(BRIDGE_INTERFACE),
            "CurrentProject",
            &(),
        )
        .await?;
    reply.body().deserialize()
}

const MAX_ITEMS: usize = 12;
const MAX_HISTORY_BYTES: usize = 2 * 1024 * 1024;

fn recent_text(store: &ClipboardStore, enabled: bool, stopped_us: u64) -> Vec<String> {
    if !enabled {
        return Vec::new();
    }
    let Ok(mut group) = store.list_grouped() else {
        return Vec::new();
    };
    group.recent.append(&mut group.pinned);
    group
        .recent
        .sort_by_key(|i| std::cmp::Reverse((i.updated_at, i.id)));
    let mut remaining = MAX_HISTORY_BYTES;
    group
        .recent
        .into_iter()
        .filter_map(|item| {
            if item.updated_at > (stopped_us / 1000) as i64 {
                return None;
            }
            let ClipboardContent::Text { text } = item.content else {
                return None;
            };
            remaining = remaining.checked_sub(text.len())?;
            Some(text)
        })
        .take(MAX_ITEMS)
        .collect()
}

// Older extensions only know clipboard slots. Never let them substitute
// unrelated clipboard text for a selection or paste a note automatically.
fn preview_method(draft: &Draft) -> &'static str {
    if draft.needs_selection() {
        "PreviewSelection"
    } else if draft.hold {
        "HoldDictation"
    } else {
        "PreviewDictation"
    }
}

pub(super) async fn submit(
    store: Option<Arc<ClipboardStore>>,
    draft: &Draft,
    options: PreviewOptions,
) -> Result<bool, String> {
    if draft.is_empty() || !draft.requires_shell() || draft.commands.len() > 16 {
        return Err("口令数量不在支持范围内".into());
    }
    let history =
        if let Some(store) = store.filter(|_| options.history_enabled && draft.needs_clipboard()) {
            tokio::task::spawn_blocking(move || {
                recent_text(&store, options.history_enabled, options.stopped_us)
            })
            .await
            .map_err(|_| "无法读取剪贴板历史")?
        } else {
            Vec::new()
        };
    // Unicast to the Shell process. Never broadcast clipboard data or return it to ASR.
    let request = serde_json::to_string(&(draft, options, history)).map_err(|_| "无法创建预览")?;
    tokio::time::timeout(Duration::from_secs(100), async {
        let bus = zbus::Connection::session()
            .await
            .map_err(|_| "无法连接桌面")?;
        let reply = bus
            .call_method(
                Some("org.gnome.Shell"),
                BRIDGE_OBJECT_PATH,
                Some(BRIDGE_INTERFACE),
                preview_method(draft),
                &(request,),
            )
            .await
            .map_err(|_| "请检查 Koe 预览扩展")?;
        reply
            .body()
            .deserialize::<bool>()
            .map_err(|_| "无法获取预览结果".into())
    })
    .await
    .map_err(|_| "预览已超时")?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selection_needs_new_shell_even_when_mixed_or_held() {
        for (text, method, history) in [
            ("插入选中内容", "PreviewSelection", false),
            ("猫猫带上这段，猫猫先帮我拿着。", "PreviewSelection", false),
            ("比较插入选中内容和猫猫叼过来", "PreviewSelection", true),
            ("插入刚才那条", "PreviewDictation", true),
            ("明天，猫猫先帮我拿着", "HoldDictation", false),
        ] {
            let draft = Draft::parse(text, str::to_owned);
            assert_eq!(preview_method(&draft), method);
            assert_eq!(draft.needs_clipboard(), history);
        }
    }

    #[test]
    fn voice_clip_history_is_bounded_ordered_and_opt_in() {
        let dir = tempfile::tempdir().unwrap();
        let store = ClipboardStore::open(dir.path(), 50).unwrap();
        for n in 0..18 {
            store.insert_text(&format!("note-{n}")).unwrap();
        }
        let latest = store.insert_text("pinned").unwrap().unwrap();
        store.toggle_pin(latest.id).unwrap();
        assert!(recent_text(&store, false, u64::MAX).is_empty());
        let items = recent_text(&store, true, latest.updated_at as u64 * 1000);
        assert_eq!(items.len(), 12);
        assert_eq!(items.first().unwrap(), "pinned");
        assert_eq!(items[1], "note-17");
        assert_eq!(
            recent_text(&store, true, latest.updated_at as u64 * 1000 - 1)[0],
            "note-17"
        );
    }
}
