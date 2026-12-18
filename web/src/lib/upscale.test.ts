import { afterEach, describe, expect, it, vi } from 'vitest';
import { pageUrl, type UpscaleInfo } from './api';
import { clearRememberedUpscale, loadUpscale, rememberUpscale } from './load';
import { forAll } from './prop.test-util';
import { parseSettings } from './settings.svelte';
import { hasPendingUpscale, readerPageUrl, shouldUpscalePage, upscaleScale } from './upscale';

const enabledCap: UpscaleInfo = { enabled: true, scale: 2, max_edge: 1600 };
const disabledCap: UpscaleInfo = { enabled: false, scale: 2, max_edge: 1600 };

afterEach(() => {
	clearRememberedUpscale();
	vi.restoreAllMocks();
});

describe('shouldUpscalePage', () => {
	it('enables upscaling only when user, server, dimensions and max_edge all allow it', () => {
		expect(shouldUpscalePage(true, enabledCap, 800, 1200)).toBe(true);
		expect(shouldUpscalePage(true, enabledCap, 1600, 1200)).toBe(true);
		expect(shouldUpscalePage(true, enabledCap, 1200, 1600)).toBe(true);
		expect(shouldUpscalePage(true, enabledCap, 1600, 1600)).toBe(true);
	});

	it('bypasses high-res pages strictly above max_edge', () => {
		expect(shouldUpscalePage(true, enabledCap, 1601, 1200)).toBe(false);
		expect(shouldUpscalePage(true, enabledCap, 1200, 1601)).toBe(false);
		expect(shouldUpscalePage(true, enabledCap, 2400, 3400)).toBe(false);
	});

	it('bypasses when user toggle is off, server disables upscaling, or capability is missing', () => {
		expect(shouldUpscalePage(false, enabledCap, 800, 1200)).toBe(false);
		expect(shouldUpscalePage(true, disabledCap, 800, 1200)).toBe(false);
		expect(shouldUpscalePage(true, undefined, 800, 1200)).toBe(false);
	});

	it('rejects missing, zero, negative, or non-finite dimensions and limits', () => {
		expect(shouldUpscalePage(true, enabledCap, 0, 1200)).toBe(false);
		expect(shouldUpscalePage(true, enabledCap, 800, 0)).toBe(false);
		expect(shouldUpscalePage(true, enabledCap, -800, 1200)).toBe(false);
		expect(shouldUpscalePage(true, enabledCap, Number.NaN, 1200)).toBe(false);
		expect(shouldUpscalePage(true, enabledCap, Number.POSITIVE_INFINITY, 1200)).toBe(false);
		expect(shouldUpscalePage(true, { enabled: true, scale: 2, max_edge: 0 }, 800, 1200)).toBe(false);
	});

	it('property: matches exact threshold predicate across arbitrary dimensions', () => {
		forAll(
			'should-upscale-page',
			(rng) => ({
				enabled: rng.bool(),
				cap: rng.pick([
					undefined,
					disabledCap,
					enabledCap,
					{ enabled: true, scale: 2, max_edge: rng.int(256, 4096) }
				]),
				width: rng.pick([0, -10, rng.int(1, 5000)]),
				height: rng.pick([0, -10, rng.int(1, 5000)])
			}),
			({ enabled, cap, width, height }) => {
				const expected = Boolean(
					enabled && cap?.enabled && width > 0 && height > 0 && Math.max(width, height) <= cap.max_edge
				);
				expect(shouldUpscalePage(enabled, cap, width, height)).toBe(expected);
			},
			{ runs: 300 }
		);
	});
});

describe('pageUrl and readerPageUrl', () => {
	const versioned = '/api/archives/7/pages/3?v=abc123';

	it('preserves base URL identically when neither w nor upscale is requested', () => {
		expect(pageUrl(versioned)).toBe(versioned);
		expect(pageUrl(versioned, {})).toBe(versioned);
		expect(pageUrl(versioned, { upscale: false })).toBe(versioned);
		expect(pageUrl(versioned, { w: 0, upscale: false })).toBe(versioned);
	});

	it('appends w and upscale=1 cleanly alongside existing v query param or bare path', () => {
		expect(pageUrl(versioned, { upscale: true })).toBe('/api/archives/7/pages/3?v=abc123&upscale=1');
		expect(pageUrl(versioned, { w: 1440 })).toBe('/api/archives/7/pages/3?v=abc123&w=1440');
		expect(pageUrl(versioned, { w: 1440, upscale: true })).toBe(
			'/api/archives/7/pages/3?v=abc123&w=1440&upscale=1'
		);
		expect(pageUrl('/api/archives/7/pages/3', { upscale: true })).toBe('/api/archives/7/pages/3?upscale=1');
		expect(pageUrl('/api/archives/7/pages/3', { w: 2160, upscale: true })).toBe(
			'/api/archives/7/pages/3?w=2160&upscale=1'
		);
		// Does not duplicate params when already present.
		expect(pageUrl('/api/archives/7/pages/3?v=abc123&upscale=1', { upscale: true })).toBe(
			'/api/archives/7/pages/3?v=abc123&upscale=1'
		);
	});

	it('keeps high-res and disabled-server reader URLs completely unchanged', () => {
		expect(readerPageUrl(versioned, 800, 1200, true, enabledCap)).toBe(
			'/api/archives/7/pages/3?v=abc123&upscale=1'
		);
		expect(readerPageUrl(versioned, 1000, 1500, true, enabledCap, 1440)).toBe(
			'/api/archives/7/pages/3?v=abc123&w=1440&upscale=1'
		);
		// High-res page bypasses upscaling to avoid cache fragmentation.
		expect(readerPageUrl(versioned, 2000, 3000, true, enabledCap)).toBe(versioned);
		expect(readerPageUrl(versioned, 2000, 3000, true, enabledCap, 1440)).toBe(
			'/api/archives/7/pages/3?v=abc123&w=1440'
		);
		// Disabled or missing server capability bypasses upscaling even when user preference is on.
		expect(readerPageUrl(versioned, 800, 1200, true, disabledCap)).toBe(versioned);
		expect(readerPageUrl(versioned, 800, 1200, true, undefined)).toBe(versioned);
		expect(upscaleScale(enabledCap)).toBe(2);
		expect(upscaleScale(undefined)).toBe(2);
		expect(upscaleScale({ enabled: true, scale: 4, max_edge: 1600 })).toBe(4);
	});
});

describe('hasPendingUpscale', () => {
	const urls = [
		'/api/archives/7/pages/1?v=1&upscale=1',
		'/api/archives/7/pages/2?v=1&upscale=1',
		'/api/archives/7/pages/3?v=1'
	];
	const isUp = (i: number) => i < 2;
	const urlFor = (i: number) => urls[i] ?? '';

	it('reports true when any visible upscaled page has not settled yet', () => {
		const settled = new Set<string>();
		expect(hasPendingUpscale([0], isUp, urlFor, settled)).toBe(true);
		expect(hasPendingUpscale([0, 1], isUp, urlFor, settled)).toBe(true);
		settled.add(urls[0]);
		expect(hasPendingUpscale([0], isUp, urlFor, settled)).toBe(false);
		expect(hasPendingUpscale([0, 1], isUp, urlFor, settled)).toBe(true);
		settled.add(urls[1]);
		expect(hasPendingUpscale([0, 1], isUp, urlFor, settled)).toBe(false);
	});

	it('ignores high-res or non-upscaled pages and empty indices', () => {
		const settled = new Set<string>();
		expect(hasPendingUpscale([], isUp, urlFor, settled)).toBe(false);
		expect(hasPendingUpscale([2], isUp, urlFor, settled)).toBe(false);
	});
});

describe('upscale settings and capability loading', () => {
	it('defaults upscale to false and parses only boolean values from stored settings', () => {
		expect(parseSettings(null).upscale).toBe(false);
		expect(parseSettings('{}').upscale).toBe(false);
		expect(parseSettings('{"upscale":true}').upscale).toBe(true);
		expect(parseSettings('{"upscale":false}').upscale).toBe(false);
		expect(parseSettings('{"upscale":"true"}').upscale).toBe(false);
		expect(parseSettings('{"upscale":1}').upscale).toBe(false);
	});

	it('loads server upscale info, tolerates missing field, and falls back to last seen capability offline', async () => {
		vi.spyOn(console, 'warn').mockImplementation(() => {});

		const oldServer = vi.fn().mockResolvedValue(
			Response.json({ name: '书库', version: '0.1', archives: 1, require_token: false })
		);
		expect(await loadUpscale(oldServer)).toBeNull();

		const enabledServer = vi.fn().mockResolvedValue(
			Response.json({ name: '书库', version: '0.1', archives: 1, require_token: false, upscale: enabledCap })
		);
		expect(await loadUpscale(enabledServer)).toEqual(enabledCap);

		const offline = vi.fn().mockRejectedValue(new TypeError('offline'));
		expect(await loadUpscale(offline)).toEqual(enabledCap);

		const disabledServer = vi.fn().mockResolvedValue(
			Response.json({ name: '书库', version: '0.1', archives: 1, require_token: false, upscale: disabledCap })
		);
		expect(await loadUpscale(disabledServer)).toEqual(disabledCap);

		rememberUpscale(undefined);
		expect(await loadUpscale(offline)).toBeNull();
	});
});
