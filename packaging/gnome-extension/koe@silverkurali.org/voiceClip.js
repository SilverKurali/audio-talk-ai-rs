// Pure model shared by the Shell overlay and the regression tests.
const MAX_BYTES = 1024 * 1024;
const secret = /(?:-----BEGIN [\w ]*PRIVATE KEY-----|(?:^|[^\w])(?:sk-[\w-]{16,}|gh[pousr]_[\w-]{20,}|github_pat_\w+|AKIA[A-Z0-9]{16}|bearer\s+\S+)|(?:pass(?:word|wd)?|密码|口令密钥|api[_-]?key|secret|token|authorization|signature)["']?\s*[:=]\s*\S+)/i;

export function safeText(value) {
    return typeof value === 'string' && value.length <= MAX_BYTES &&
        value.trim() !== '' && !value.includes('\0') && !secret.test(value) &&
        new TextEncoder().encode(value).length <= MAX_BYTES;
}

export function choices(live, history) {
    return [...new Set([live, ...history].filter(safeText))];
}

// Anchored markers distinguish diagnostics from calls such as log::error!().
// Keep matching bounded on the Shell thread. Never modify the source text.
const kinds = [
    {kind: 'url', hint: /网址|链接|网站|\burl\b/i, patterns: [/^https?:\/\/\S+$/i]},
    {kind: 'path', hint: /文件|路径|目录/, patterns: [/^(?:\/(?!\/)|\.{1,2}\/|~\/)[^\n\r]+$/]},
    {
        kind: 'log', hint: /报错|日志|错误信息|异常信息|堆栈/,
        patterns: [
            /^[ \t]*(?:\w*(?:error|exception)|fatal|panic|报错|错误)(?:\[\w+\])?[:： ]/im,
            /^[ \t]*(?:traceback \(most recent call last\)|thread .+ panicked at)/im,
            /^[ \t]*\[(?:error|warn|info|debug|fatal)\]/im,
        ],
    },
    {
        kind: 'code', hint: /代码|源码|函数|脚本/,
        patterns: [
            /^[ \t]*(?:(?:pub|async|export|public|static) +)*(?:fn|def|function|class|const|let|var|import|return|struct) +\S/m,
            /^[ \t]*(?:\x60{3}|#!\/|#include\b|[\w.]+[ \t]*=(?!=)\s*\S|[\w.]+\([^\n]*\)[ \t]*$)/m,
            /[{};][ \t]*$/m,
        ],
    },
];

function classify(text) {
    const start = text.slice(0, 4096);
    return kinds.find(k => k.patterns.some(pattern => pattern.test(start)));
}

// Only classify the preview already supplied to the UI. Keep its exact contents.
export function previewKind(preview) {
    return classify(String(preview ?? ''))?.kind ?? 'text';
}

// One shared cue ("比较两个文件") can govern all slots. With mixed cues
// require an unambiguous hint immediately before the corresponding command.
function slotHints(draft) {
    const hints = draft.parts.map(part => kinds.filter(k => k.hint.test(part)));
    const all = new Set(hints.flat());
    if (!all.size)
        return null;
    if (all.size === 1)
        return Array(draft.commands.length).fill(all.values().next().value);
    return draft.commands.map((_, i) => hints[i].length === 1 ? hints[i][0] : null);
}

export function alternatives(draft, items, slot) {
    const hint = slotHints(draft)?.[slot];
    if (!hint)
        return items;
    const matches = [], others = [];
    for (const item of items)
        (classify(item) === hint ? matches : others).push(item);
    return [...matches, ...others];
}

export function initialSelection(draft, items, liveAvailable, selection = null) {
    const slots = [];
    const selected = draft.commands.map((_, i) => {
        if (draft.sources?.[i] === 'selection')
            return selection;
        slots.push(i);
        return null;
    });
    if (!liveAvailable || !items.length || !slots.length)
        return selected;

    const hints = slots.length === 1 ? null : slotHints(draft);
    if (!hints) {
        selected[slots.at(-1)] = items[0];
        return selected;
    }
    const remaining = items.map(text => ({text, kind: classify(text)}));
    for (const i of slots.reverse()) {
        if (!hints[i])
            continue;
        const index = remaining.findIndex(item => item.kind === hints[i]);
        if (index >= 0)
            selected[i] = remaining.splice(index, 1)[0].text;
    }
    return selected;
}

export function canConfirm(values) {
    return values.length > 0 && values.every(safeText);
}

// The layout may wrap between actors, but never before a closing mark.
// Keep the original draft intact for matching hints, output and history.
export function previewParts(draft) {
    const parts = draft.parts.map(spoken => ({spoken, suffix: ''}));
    for (let i = 1; i < parts.length; i++) {
        const suffix = parts[i].spoken.match(/^[，、。！：；？.,:;!?）】」”’)\]》…]{1,4}/u)?.[0] ?? '';
        parts[i - 1].suffix = suffix;
        parts[i].spoken = parts[i].spoken.slice(suffix.length);
    }
    return parts;
}

export function label(value, limit = 32) {
    const text = value.replace(/\r?\n/g, ' ↵ ').replace(/\t/g, '   ');
    if (text.length <= limit)
        return text;
    const front = Array.from(text.slice(0, 2 * limit));
    if (text.length <= 2 * limit && front.length <= limit)
        return text;
    const back = Array.from(text.slice(-2 * limit));
    const head = Math.floor(limit * 0.36);
    return front.slice(0, head).join('') + '…' + back.slice(head + 1 - limit).join('');
}

function gap(left, right) {
    return left && right && !/[\s（【「“‘(\[<\/]$/u.test(left) &&
        !/^[\s，、。！：；？.,:;!?）】」”’)\]>]/u.test(right) ? ' ' : '';
}

export function compose(draft, values) {
    if (draft.commands.length !== values.length || !canConfirm(values))
        throw new Error('剪贴板条目不可用');
    let result = draft.parts[0];
    for (const [i, text] of values.entries()) {
        const after = draft.parts[i + 1];
        if (text === draft.commands[i])
            result += text + after;
        else
            result += gap(result, text) + text + gap(text, after) + after;
    }
    return result;
}

// An offer can contain both a privacy marker and a useful-looking representation.
// Keep this aligned with protected_format in the GTK clipboard bridge.
export function protectedFormat(mime) {
    return /passwordmanagerhint|sensitive|secret|x-keepassxc|concealedtype/i.test(mime);
}

// GTK's legacy plain conversion can escape non-ASCII bytes. Prefer explicit UTF-8.
export function textMime(formats) {
    return formats.find(m => /^text\/plain;\s*charset=utf-8$/i.test(m)) ??
        formats.find(m => /^text\/plain$/i.test(m));
}

// Auto-paste temporarily takes ownership. Only do that if we can restore the
// prior selection or return to an empty clipboard.
export function canRestore(formats) {
    if (formats.some(protectedFormat) ||
        formats.some(m => /copied-files|cutselection|^text\/uri-list/i.test(m)))
        return false;
    return !formats.length || !!textMime(formats) || formats.some(m => m.startsWith('image/'));
}

// A small in-memory stack. Joining always creates a new note so the two
// original fragments are still available if the order was wrong.
export class NoteDeck {
    constructor() {
        this.clear();
    }

    get current() {
        return this.items[this.index];
    }

    get count() {
        return this.items.length;
    }

    add(text) {
        if (this.count >= 5 || !safeText(text) || text.length > 8192 || Array.from(text).length > 4096)
            return false;
        this.index = this.items.push(text) - 1;
        return true;
    }

    cycle() {
        if (this.count)
            this.index = (this.index + this.count - 1) % this.count;
    }

    join() {
        if (this.count < 2)
            return false;
        const previous = (this.index + this.count - 1) % this.count;
        return this.add(this.items[previous] + '\n' + this.current);
    }

    remove() {
        this.items.splice(this.index, 1);
        this.index = Math.max(0, this.index - 1);
    }

    clear() {
        this.items = [];
        this.index = 0;
    }
}
