import {test} from 'node:test';
import assert from 'node:assert/strict';
import {projectHint} from '../packaging/gnome-extension/koe@silverkurali.org/projectHint.js';

test('editor workspace and module are short labels, not raw titles', () => {
    for (const [app, title, name, module] of [
        ['Code', '● parseToken.rs - KoeLab - Visual Studio Code', 'KoeLab', 'parseToken'],
        ['com.visualstudio.code', 'src/components/Avatar.tsx — 猫猫工具 — Visual Studio Code', '猫猫工具', 'Avatar'],
        ['Cursor', 'test.py - proj-two - Cursor', 'proj-two', 'test'],
        ['Antigravity', 'Untitled-2 - Koe - Antigravity', 'Koe', ''],
        ['dev.zed.Zed', 'Probe — editor.js', 'Probe', 'editor'],
        ['jetbrains-idea', 'KoeSuite – Controller.kt', 'KoeSuite', 'Controller'],
        ['Code', '.env - Sample.project - Visual Studio Code', 'Sample.project', ''],
        ['Code', 'notes.txt - web (Workspace) - Visual Studio Code', 'web', ''],
    ])
        assert.deepEqual(projectHint(app, title), [name, module], title);
});

test('other apps, single files, ambiguous workspaces and private labels fall back to no project', () => {
    for (const [app, title] of [
        ['firefox', 'file.rs - Secret - Visual Studio Code'],
        ['code', 'file.rs - Visual Studio Code'],
        ['Code', '/home/silver/work/beta - Visual Studio Code'],
        ['Code', 'file.rs - /home/silver/Documents - Visual Studio Code'],
        ['code', 'log - Project - Extra - Visual Studio Code'],
        ['code', 'log - Secret - mail@example.org'],
        ['code', 'file - ghp_aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa - Visual Studio Code'],
        ['code', 'file - 1234567890 - Visual Studio Code'],
        ['code', 'file - sk_test - Visual Studio Code'],
        ['code', 'file - build123456 - Visual Studio Code'],
        ['code', 'file - bearer_local - Visual Studio Code'],
        ['code', 'file - 密钥文件 - Visual Studio Code'],
        ['code', 'file - nested..path - Visual Studio Code'],
        ['code', 'file - .ssh - Visual Studio Code'],
        ['chromium', 'photos - 项目管理 - Cursor'],
        ['app-code', 'read.md - koe - Visual Studio Code'],
        ['dev.zed.Zed', 'Welcome'],
        ['jetbrains-idea', null], [null, 'foo'],
    ])
        assert.deepEqual(projectHint(app, title), ['', ''], title);
});
