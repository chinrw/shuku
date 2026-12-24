import { expect, test, vi } from 'vitest';
import { forAll } from './prop.test-util';
import { cubicBezier, fade, slide } from './motion';

test('cubicBezier matches the endpoints and stays monotonic', () => {
	const ease = cubicBezier(0.2, 0.8, 0.2, 1);
	expect(ease(0)).toBe(0);
	expect(ease(1)).toBe(1);
	let last = 0;
	for (let x = 0.05; x < 1; x += 0.05) {
		const y = ease(x);
		expect(y).toBeGreaterThan(last);
		last = y;
	}
	// 前快后慢：走到一半时间已经过了大部分路程。
	expect(ease(0.5)).toBeGreaterThan(0.85);
});

test('cubicBezier with linear control points is the identity', () => {
	const linear = cubicBezier(1 / 3, 1 / 3, 2 / 3, 2 / 3);
	for (const x of [0.1, 0.25, 0.5, 0.9]) expect(linear(x)).toBeCloseTo(x, 5);
});

test('property: cubicBezier with control points in [0,1] maps [0,1] monotonically into [0,1]', () => {
	forAll(
		'cubic-bezier',
		(rng) => ({
			x1: rng.int(0, 100) / 100,
			y1: rng.int(0, 100) / 100,
			x2: rng.int(0, 100) / 100,
			y2: rng.int(0, 100) / 100
		}),
		({ x1, y1, x2, y2 }) => {
			const ease = cubicBezier(x1, y1, x2, y2);
			expect(ease(0)).toBe(0);
			expect(ease(1)).toBe(1);
			let prev = 0;
			for (let k = 1; k <= 10; k++) {
				const y = ease(k / 10);
				expect(y).toBeGreaterThanOrEqual(prev - 1e-5);
				expect(y).toBeLessThanOrEqual(1 + 1e-5);
				prev = y;
			}
		},
		{ runs: 150 }
	);
});

test('slide and fade use faster exit durations, easeOut, and honor reduced motion', () => {
	const dummy = {} as Element;
	vi.stubGlobal('window', { matchMedia: () => ({ matches: false }) });
	try {
		const slideIn = slide(dummy, { from: 'right' }, { direction: 'in' });
		const slideOut = slide(dummy, { from: 'right' }, { direction: 'out' });
		const slideNone = slide(dummy, { from: null }, { direction: 'out' });
		expect(slideIn.duration).toBe(320);
		expect(slideOut.duration).toBe(210);
		expect(slideNone.duration).toBe(0);
		expect(slideOut.easing?.(0.5)).toBeGreaterThan(0.85);

		const fadeIn = fade(dummy, undefined, { direction: 'in' });
		const fadeOut = fade(dummy, undefined, { direction: 'out' });
		expect(fadeIn.duration).toBe(280);
		expect(fadeOut.duration).toBe(200);
		expect(fadeIn.easing?.(0.5)).toBeGreaterThan(0.85);
		expect(fadeOut.easing?.(0.5)).toBeGreaterThan(0.85);
	} finally {
		vi.unstubAllGlobals();
	}

	vi.stubGlobal('window', { matchMedia: () => ({ matches: true }) });
	try {
		expect(slide(dummy, { from: 'bottom' }, { direction: 'out' }).duration).toBe(0);
		expect(fade(dummy, undefined, { direction: 'out' }).duration).toBe(0);
	} finally {
		vi.unstubAllGlobals();
	}
});
