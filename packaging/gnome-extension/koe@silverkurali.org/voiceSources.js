// Source data stays in the local preview. Only the user's spoken fragments and
// the type of each placeholder cross the application / Shell boundary.
import {alternatives, canRestore, choices, initialSelection, safeText, textMime} from './voiceClip.js';

export function sourceSlots(draft) {
    if (draft.sources === undefined)
        return draft.commands.map(() => 'clipboard');
    if (!Array.isArray(draft.sources) || draft.sources.length !== draft.commands.length ||
        !draft.sources.every(type => type === 'clipboard' || type === 'selection'))
        throw new Error('Invalid dictation sources');
    return draft.sources;
}

async function readOffer(bridge, source, stopped) {
    const primary = source === 'selection';
    const empty = primary ? '未获取选区，请选中文字后重试' : '剪贴板没有文本';
    const changed = primary ? '停录后选区已更改，请重新选择' : '停录后剪贴板已更改，请选一条';
    const timestamp = primary ? bridge.primaryChangedUs : bridge.clipChangedUs;
    if (timestamp > stopped)
        return {reason: changed};
    const formats = bridge.getClipboardFormats(source);
    if (formats.some(m => /passwordmanagerhint|sensitive|secret/i.test(m)))
        return {reason: '已跳过受保护内容'};
    if (formats.some(m => m.startsWith('image/') || /copied-files|^text\/uri-list/i.test(m)))
        return {reason: primary ? empty : '图片或文件暂不支持，请选文本'};
    const mime = textMime(formats);
    if (!mime)
        return {reason: empty};
    try {
        const bytes = await bridge.readClipboard(mime, source);
        if (bytes.length > 1024 * 1024)
            return {reason: '文本超过 1 MiB，请缩小范围'};
        const value = new TextDecoder('utf-8', {fatal: true, ignoreBOM: true}).decode(bytes);
        if (!value.trim())
            return {reason: empty};
        if (!safeText(value))
            return {reason: '已隐藏可能敏感的文本'};
        return {value};
    } catch {
        return {reason: '读取失败，请重新选择'};
    }
}

export async function captureSources(draft, bridge, history, stopped) {
    const sources = sourceSlots(draft);
    const needsClip = sources.includes('clipboard');
    const {clipSerial, primarySerial} = bridge;
    const [clip, primary] = await Promise.all([
        needsClip ? readOffer(bridge, 'clipboard', stopped) : {},
        sources.includes('selection') ? readOffer(bridge, 'selection', stopped) : {},
    ]);
    // Either owner can change while the other transfer is still pending.
    if (clipSerial !== bridge.clipSerial) {
        clip.value = null;
        clip.reason = '停录后剪贴板已更改，请选一条';
    }
    if (primarySerial !== bridge.primarySerial) {
        primary.value = null;
        primary.reason = '停录后选区已更改，请重新选择';
    }
    const items = needsClip ? choices(clip.value, history) : [];
    const selection = primary.value ?? null;
    const values = initialSelection(draft, items, !!clip.value, selection);
    const reasons = sources.map(source => source === 'selection' ? primary.reason : clip.reason);
    return {values, items, selection, reasons};
}

export function slotMenu(draft, model, index) {
    const candidates = sourceSlots(draft)[index] === 'selection'
        ? (model.selection ? [model.selection] : [])
        : alternatives(draft, model.items, index);
    return [...candidates, draft.commands[index]];
}

// A paste into the source editor would replace exactly the text we just read.
// Never submit a potentially multiline excerpt to a terminal on window change.
export function canPasteSelection(original, target, terminal, formats) {
    return !!original && !!target && original !== target && !terminal && canRestore(formats);
}
