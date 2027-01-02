import test from 'node:test';
import assert from 'node:assert/strict';
import {compose, choices, initialSelection, label, safeText, canConfirm} from '../packaging/gnome-extension/koe@silverkurali.org/voiceClip.js';

const path = '/home/silver/下载/work/work2/HANDOFF.md';
const draft = {parts: ['交接文档放在', '，里面有下一步计划。'], commands: ['猫猫，叼过来']};
test('long path is kept byte-for-byte, even if the chip is abbreviated', () => {
    assert.equal(compose(draft, [path]), '交接文档放在 /home/silver/下载/work/work2/HANDOFF.md，里面有下一步计划。');
    const long = path.repeat(15);
    assert.ok(label(long).includes('…'));
    assert.ok(label(long).endsWith('HANDOFF.md'));
    assert.equal(compose({parts: ['', ''], commands: ['插入刚才那条']}, [long]), long);
});
test('indentation, trailing space, punctuation, embedded commands and URLs survive', () => {
    const code = '  fn 你好() {\r\n\t// 猫猫，叼过来\r\n}  ';
    assert.equal(compose(draft, [code]), '交接文档放在  fn 你好() {\r\n\t// 猫猫，叼过来\r\n}  ，里面有下一步计划。');
    assert.equal(compose(draft, ['https://e.test/a?b=2&c=3#id']), '交接文档放在 https://e.test/a?b=2&c=3#id，里面有下一步计划。');
    assert.equal(compose(draft, [draft.commands[0]]), '交接文档放在猫猫，叼过来，里面有下一步计划。');
});
test('multiple files ignore logs, keep copy order and can be replaced separately', () => {
    const pair = {parts: ['比较两个文件', '和', '。'], commands: ['猫猫叼过来', '插入刚才那条']};
    const items = choices('/tmp/b', ['/tmp/b', 'error 42', '/tmp/a']);
    assert.deepEqual(initialSelection(pair, items, true), ['/tmp/a', '/tmp/b']);
    assert.equal(compose(pair, ['/tmp/a','/tmp/c']), '比较两个文件 /tmp/a 和 /tmp/c。');
    assert.deepEqual(initialSelection(pair, ['/tmp/b'], true), [null, '/tmp/b']);
});
test('different hints resolve by slot, ambiguous history stays unselected', () => {
    const commands = ['插入刚才那条', '猫猫叼过来'];
    const items = ['https://foo.bar', '/tmp/A', '/tmp/old'];
    const pick = parts => initialSelection({parts, commands}, items, true);
    assert.deepEqual(pick(['文件', '网址', '。']), ['/tmp/A', 'https://foo.bar']);
    assert.deepEqual(pick(['网址', '文件', '。']), ['https://foo.bar', '/tmp/A']);
    assert.deepEqual(pick(['比较', '和', '。']), [null, 'https://foo.bar']);
    assert.deepEqual(pick(['代码', '文件', '。']), [null, '/tmp/A']);
});
test('empty clipboard, changed owner, images and secrets never silently fall back', () => {
    assert.deepEqual(initialSelection(draft, [path], false), [null]);
    for (const bad of ['', '   ', 'key\0bad', 'AB'.repeat(524289), 'sk-'+'x'.repeat(35), 'password=example', 'https://host/?token=12345678']) {
        assert.equal(safeText(bad), false);
        assert.equal(canConfirm([bad]), false);
    }
    assert.equal(canConfirm([path, null]), false);
    assert.equal(canConfirm([path]), true);
    assert.deepEqual(choices(null, ['password=example', path]), [path]);
});

test('GTK offers escaped bytes before UTF-8, preserve the Chinese path on read and restore', async () => {
    const {textMime} = await import('../packaging/gnome-extension/koe@silverkurali.org/voiceClip.js');
    assert.equal(textMime(['text/plain', 'text/plain;charset=utf-8']), 'text/plain;charset=utf-8');
    assert.equal(textMime(['text/plain; charset=UTF-8']), 'text/plain; charset=UTF-8');
    assert.equal(textMime(['text/plain']), 'text/plain');
});

test('paste needs a restorable clipboard, including no original owner', async () => {
    const {canRestore} = await import('../packaging/gnome-extension/koe@silverkurali.org/voiceClip.js');
    for (const formats of [[], ['text/plain'], ['image/png']])
        assert.equal(canRestore(formats), true);
    for (const formats of [['text/plain', 'x-kde-passwordManagerHint'], ['text/uri-list', 'text/plain'],
        ['application/octet-stream'], ['x-special/gnome-copied-files']])
        assert.equal(canRestore(formats), false);
});
