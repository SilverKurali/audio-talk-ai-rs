import assert from 'node:assert/strict';
import test from 'node:test';
import {deliveryMotion} from '../packaging/gnome-extension/koe@silverkurali.org/voiceCatMotion.js';

test('the note emerges with the mouth, stays attached through braking, then lands on the chip', () => {
    for (const target of [42, 291, 527, 663]) {
        const {pose, start, brake, toss, land, duration} = deliveryMotion(700, target, -83, true);
        assert.ok(start >= 500 && brake - start > 800 && toss - brake >= 250);
        assert.ok(land - toss >= 550 && duration - land >= 700);
        assert.ok(pose(0).y > 90 && pose(duration).y > 90);
        assert.ok(pose(240).y > 68 && pose(240).y < 90);
        for (let t = 0; t <= toss; t += 10) {
            const {mouth, note} = pose(t);
            assert.equal(mouth.x, note.x);
            assert.equal(mouth.y, note.y);
        }
        assert.ok(Math.abs(pose(land).note.x - target) < 0.01);
        assert.ok(Math.abs(pose(land).note.y + 83) < 0.01);
        assert.equal(pose(duration).glow, 0);
        assert.equal(pose(duration).portal, 0);
    }
});

test('travel time scales with distance, with no abrupt jumps on a 30 Hz desktop', () => {
    const near = deliveryMotion(700, 345, -84, true);
    const far = deliveryMotion(700, 50, -84, true);
    assert.ok(far.duration > near.duration);
    for (const {pose, duration} of [near, far, deliveryMotion(700, 641, -260, true)]) {
        for (let t = 0; t < duration; t += 1000 / 30) {
            const a = pose(t), b = pose(t + 1000 / 30);
            assert.ok(Math.hypot(a.x - b.x, a.y - b.y) < 23, 'cat at ' + t);
            assert.ok(Math.hypot(a.note.x - b.note.x, a.note.y - b.note.y) < 26, 'note at ' + t);
        }
    }
});

test('a missing item gets a shrug, never a paper or a successful landing', () => {
    const {pose, toss, duration} = deliveryMotion(500, 180, -80, false);
    assert.ok(pose(toss + 200).shrug > 0.9);
    for (let t = 0; t < duration; t += 12) {
        assert.equal(pose(t).note, null);
        assert.equal(pose(t).glow, 0);
    }
});

test('the toss clears the face before the paper floats up past the eyes', () => {
    for (const target of [42, 291, 527, 663]) {
        const {pose, toss, land} = deliveryMotion(700, target, -83, true);
        for (let t = toss; t < land; t += 5) {
            const {note, x, y, chin} = pose(t);
            const height = y + chin - note.y;
            if (height > 4 && height < 28)
                assert.ok(Math.abs(note.x - x) > 32, 'paper clears the eyes at ' + t);
        }
    }
});
