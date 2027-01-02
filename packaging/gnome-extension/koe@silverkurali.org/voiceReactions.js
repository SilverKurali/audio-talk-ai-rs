export function recordingLabel({detail = ''}) {
    return detail.startsWith('填表中 · ') ? '正在填表' : '正在录音';
}

export function correctionLabel({state, detail = ''}) {
    if (state !== 'recording')
        return '';
    return detail.startsWith('已倒带 · ') || detail.startsWith('已纠正 · ') ? detail : '';
}

// The voice service provides a state, not microphone samples. Do not infer
// loudness or store a transcript here. Consecutive partials share one clock.
export function voiceReaction(snapshot, correcting) {
    if (!snapshot?.capsuleEnabled || !snapshot.voiceEnabled)
        return null;
    switch (snapshot.state) {
    case 'recording': return correcting ? 'rewind' : 'listen';
    case 'connecting':
    case 'stopping':
    case 'stopping_delayed': return 'think';
    default: return null;
    }
}

export class TapSequence {
    constructor() {
        this.reset();
    }

    reset() {
        this.taps = [];
    }

    press(ms) {
        this.taps = this.taps.filter(t => ms - t <= 900);
        this.taps.push(ms);
        if (this.taps.length < 3)
            return 'tap';
        this.reset();
        return 'secret';
    }
}

export const reactionDuration = {tap: 1180, secret: 2600, carry: 2300};

const timing = {
    cat:      {breath: 1570, nod: 1450, lift: 8, lean: 1},
    gemini:   {breath: 1960, nod: 1600, lift: 14, lean: -1},
    chatgpt:  {breath: 2570, nod: 2090, lift: 10, lean: 1},
    deepseek: {breath: 2310, nod: 2350, lift: 6, lean: -1},
    claude:   {breath: 2780, nod: 1830, lift: 5, lean: 1},
    grok:     {breath: 1830, nod: 1260, lift: 13, lean: -1},
};
const ease = (ms, a, b) => {
    const t = Math.max(0, Math.min(1, (ms - a) / (b - a)));
    return t * t * (3 - 2 * t);
};
const pulse = (ms, start, peak, end) => ease(ms, start, peak) - ease(ms, peak, end);
const cycle = (t, period) => Math.sin(2 * Math.PI * t / period);

// Local stage is 200 by 200 logical units. Alternate hand-drawn keys on
// physical beats. Keep the line of action and the feet continuous between keys.
export function reactionPose(id, mode, ms) {
    const {breath, nod, lift, lean} = timing[id];
    const air = cycle(ms, breath);
    const beat = ms % nod;
    const nodding = pulse(beat, nod * .55, nod * .68, nod * .83);
    let frame = 0, x = 100, y = 100 + 1.9 * air, angle = 0;
    let wave = 0, shrug = 0, hop = 0, chin = 0, ear = 0, sleep = 0;
    let accent = 0;
    switch (mode) {
    case 'idle': {
        // Drowsy breathing and a slow ear flick, with an occasional wake-up.
        const wake = pulse(ms % 8400, 5500, 6210, 7550);
        frame = wake > .48 ? 1 : 0;
        sleep = 1 - wake;
        chin = sleep * (3 + air);
        ear = pulse(ms % 3250, 1830, 1970, 2220);
        y -= 4 * wake;
        angle = lean * (air * 2.4 - 4 * wake);
        accent = sleep;
        break;
    }
    case 'listen':
        frame = nodding > .4 ? 2 : 1;
        y += 4 * nodding;
        angle = lean * (1.8 * air + 5 * nodding);
        ear = .55 + .45 * cycle(ms, 550);
        chin = -1 + 3 * nodding;
        accent = 1;
        break;
    case 'think':
        frame = 3;
        angle = lean * (4 * cycle(ms, 2420) - 2);
        chin = 2 * air;
        ear = nodding;
        accent = 1;
        break;
    case 'rewind': {
        const wind = pulse(ms, 0, 130, 300);
        const swipe = pulse(ms, 120, 350, 920);
        frame = ms < 115 || ms > 1100 ? 1 : 4;
        x += 7 * wind - 11 * swipe;
        y += 3 * wind - 5 * swipe;
        angle = 6 * wind - 9 * swipe;
        wave = swipe;
        ear = wind;
        accent = pulse(ms, 60, 245, 1110);
        break;
    }
    case 'carry':
        frame = ms < 480 ? 5 : 6;
        hop = pulse(ms, 335, 590, 940);
        chin = 3 * pulse(ms, 0, 320, 560);
        shrug = ease(ms, 370, 650) * .68;
        y += chin - lift * hop;
        x += lean * 7 * (1 - ease(ms, 40, 590));
        angle = lean * (3 * air - 5 * hop);
        accent = pulse(ms, 480, 760, 1520);
        break;
    case 'tap':
        frame = 7;
        hop = pulse(ms, 50, 240, 535);
        wave = pulse(ms, 80, 340, 1080);
        ear = 1 - wave;
        angle = lean * (7 * cycle(ms, 490) * (1 - ease(ms, 220, 1080)));
        y -= lift * hop;
        accent = pulse(ms, 40, 240, 1000);
        break;
    case 'secret':
        frame = ms < 225 ? 7 : 8;
        hop = pulse(ms, 190, 460, 830) + .47 * pulse(ms, 840, 1050, 1340);
        shrug = pulse(ms, 140, 480, 2100);
        chin = 4 * pulse(ms, 0, 160, 340);
        angle = lean * (5 * cycle(ms, 900) * (1 - ease(ms, 1220, 2350)));
        y += chin - hop * (lift + 3);
        accent = pulse(ms, 170, 470, 2460);
        break;
    }
    const p = {id, mode, frame, x, y, angle, ms, accent};
    if (id === 'cat') {
        const blink = Math.max(sleep, pulse(ms % 2670, 1050, 1130, 1220), mode === 'secret' ? shrug : 0);
        p.cat = {
            x: 54, y: 36, dir: 1, chin, blink, wave, ear, shrug, hop,
            speed: 0, stride: 0, portal: 0, squash: .04 * air, tail: 6 * cycle(ms, 1180),
            note: mode === 'carry' ? {x: 68, y: 36 + chin, size: 1, angle: .15 * air} : null,
        };
    }
    return p;
}
