import { describe, expect, test, vi } from 'vitest';
import { forAll, shrinkString } from './prop.test-util';
import { isPageSize } from './pages';
import { isUpscalePrefetch } from './upscale';
import { parseSettings, settings, WEBTOON_WIDTH } from './settings.svelte';
import { activeThemes, DEFAULT_DARK, DEFAULT_LIGHT, findTheme, themeGroups, THEMES, TOKENS } from './themes';

describe('THEMES', () => {
	test('ids are unique and every theme defines every token as #rrggbb', () => {
		expect(new Set(THEMES.map((theme) => theme.id)).size).toBe(THEMES.length);
		for (const theme of THEMES) {
			expect(Object.keys(theme.colors).sort()).toEqual([...TOKENS].sort());
			for (const value of Object.values(theme.colors)) expect(value).toMatch(/^#[0-9a-f]{6}$/);
		}
	});

	// WCAG 2.1: body text 4.5:1 on every background; muted text 4.5:1 on the page and 4:1 on cards and
	// popovers; solid fills 4.5:1 under on-accent; colored text, focus rings (link) and the segmented
	// control (accent on sunken, reading.mjs) 3:1.
	test.each(THEMES.map((theme) => [theme.id, theme.colors] as const))('%s is readable', (_, c) => {
		for (const background of [c.bg, c.surface, c.raised, c.chip, c.sunken]) {
			expect(contrast(c.fg, background)).toBeGreaterThanOrEqual(4.5);
		}
		expect(contrast(c.muted, c.bg)).toBeGreaterThanOrEqual(4.5);
		for (const background of [c.surface, c.raised]) {
			expect(contrast(c.muted, background)).toBeGreaterThanOrEqual(4);
		}
		for (const fill of [c.accent, c.new, c.danger]) {
			expect(contrast(c['on-accent'], fill)).toBeGreaterThanOrEqual(4.5);
		}
		for (const color of [c.link, c.danger, c.artist, c.group, c.parody]) {
			for (const background of [c.bg, c.surface, c.raised, c.chip]) {
				expect(contrast(color, background)).toBeGreaterThanOrEqual(3);
			}
		}
		expect(contrast(c.new, c.bg)).toBeGreaterThanOrEqual(3);
		expect(contrast(c.accent, c.sunken)).toBeGreaterThanOrEqual(3);
	});

	// Popovers and drawers (raised) sit visibly above cards (surface), dividers on raised use
	// chip-border, and light cards are not darker than the page.
	test.each(THEMES.map((theme) => [theme.id, theme] as const))('%s keeps its elevation order', (_, theme) => {
		const c = theme.colors;
		expect(luminance(c.raised)).toBeGreaterThan(luminance(c.surface));
		expect(contrast(c.raised, c.surface)).toBeGreaterThanOrEqual(1.04);
		expect(contrast(c['chip-border'], c.raised)).toBeGreaterThanOrEqual(1.35);
		if (theme.scheme === 'light') expect(luminance(c.surface)).toBeGreaterThanOrEqual(luminance(c.bg));
	});

	test('delta-derived palettes match every original CSS variable byte-for-byte', () => {
		const expected: Record<string, readonly string[]> = {
			exhentai: [
				'#34353b', '#43464e', '#2b2c31', '#4b4f57', '#4f535b', '#6d7179',
				'#dddddd', '#b4b7bc', '#7c8087', '#50545c', '#7dbbf3', '#3b97ea',
				'#0f1b2a', '#e8833a', '#fb8c8c', '#5fc0f5', '#36d7b7', '#ea8db0'
			],
			ehentai: [
				'#e3e0d1', '#edebdf', '#d6d1bd', '#f4f1e2', '#f2efdf', '#806769',
				'#5c0d11', '#735a5c', '#a8999a', '#cfcab6', '#9b4e03', '#9b4e03',
				'#ffffff', '#bb5219', '#b91c1c', '#0f6ba8', '#0e7f69', '#a8325e'
			],
			graphite: [
				'#1c1d20', '#26272b', '#161719', '#2f3035', '#34353a', '#55565c',
				'#e6e6e6', '#a3a3a8', '#75767c', '#3a3b40', '#f0a13a', '#f0a13a',
				'#1c1d20', '#f97316', '#f87171', '#22a7f0', '#36d7b7', '#e0608e'
			],
			'tokyonight-night': [
				'#1a1b26', '#292e42', '#16161e', '#3b4261', '#3b4261', '#545c7e',
				'#c0caf5', '#a9b1d6', '#737aa2', '#3b4261', '#7aa2f7', '#7aa2f7',
				'#16161e', '#ff9e64', '#f7768e', '#7dcfff', '#73daca', '#bb9af7'
			],
			'tokyonight-storm': [
				'#24283b', '#292e42', '#1f2335', '#3b4261', '#3b4261', '#545c7e',
				'#c0caf5', '#a9b1d6', '#737aa2', '#3b4261', '#7aa2f7', '#7aa2f7',
				'#1f2335', '#ff9e64', '#f7768e', '#7dcfff', '#73daca', '#bb9af7'
			],
			'tokyonight-moon': [
				'#222436', '#2f334d', '#1e2030', '#3b4261', '#3b4261', '#545c7e',
				'#c8d3f5', '#a9b1d6', '#737aa2', '#3b4261', '#82aaff', '#82aaff',
				'#1e2030', '#ff966c', '#ff757f', '#86e1fc', '#4fd6be', '#c099ff'
			],
			'tokyonight-day': [
				'#e1e2e7', '#e9e9ed', '#d0d5e3', '#f3f3f6', '#ececf0', '#8990b3',
				'#2e4f9e', '#4f5d95', '#848cb5', '#c4c8da', '#2563c9', '#2563c9',
				'#ffffff', '#b15c00', '#c64343', '#007197', '#387068', '#7847bd'
			],
			'catppuccin-latte': [
				'#e6e9ef', '#eff1f5', '#dce0e8', '#f7f8fa', '#e6e9ef', '#9ca0b0',
				'#4c4f69', '#5c5f77', '#8c8fa1', '#ccd0da', '#1e66f5', '#1e66f5',
				'#ffffff', '#c94f06', '#d20f39', '#13707f', '#0f6e73', '#b3348f'
			],
			'catppuccin-frappe': [
				'#303446', '#414559', '#292c3c', '#494e63', '#51576d', '#626880',
				'#c6d0f5', '#b5bfe2', '#838ba7', '#51576d', '#8caaee', '#8caaee',
				'#232634', '#ef9f76', '#ea999c', '#85c1dc', '#81c8be', '#f4b8e4'
			],
			'catppuccin-macchiato': [
				'#24273a', '#363a4f', '#1e2030', '#40445a', '#494d64', '#5b6078',
				'#cad3f5', '#a5adcb', '#8087a2', '#494d64', '#8aadf4', '#8aadf4',
				'#181926', '#f5a97f', '#ed8796', '#7dc4e4', '#8bd5ca', '#f5bde6'
			],
			'catppuccin-mocha': [
				'#1e1e2e', '#313244', '#181825', '#3b3d4f', '#45475a', '#585b70',
				'#cdd6f4', '#a6adc8', '#7f849c', '#45475a', '#89b4fa', '#89b4fa',
				'#11111b', '#fab387', '#f38ba8', '#74c7ec', '#94e2d5', '#f5c2e7'
			]
		};
		expect(THEMES.map((t) => t.id)).toEqual(Object.keys(expected));
		for (const theme of THEMES) {
			const values = TOKENS.map((token) => theme.colors[token]);
			expect(values, theme.id).toEqual(expected[theme.id]);
		}
	});
});

describe('activeThemes', () => {
	test('system uses the chosen dark and light themes', () => {
		const pair = activeThemes('system', 'catppuccin-mocha', 'tokyonight-day');
		expect(pair.dark.id).toBe('catppuccin-mocha');
		expect(pair.light.id).toBe('tokyonight-day');
	});

	test('a fixed theme is used for both schemes', () => {
		const pair = activeThemes('graphite', DEFAULT_DARK, DEFAULT_LIGHT);
		expect(pair.dark.id).toBe('graphite');
		expect(pair.light.id).toBe('graphite');
	});

	test('unknown ids and themes of the wrong scheme fall back to the defaults', () => {
		const pair = activeThemes('system', 'catppuccin-latte', 'removed');
		expect(pair.dark.id).toBe(DEFAULT_DARK);
		expect(pair.light.id).toBe(DEFAULT_LIGHT);
		expect(activeThemes('removed', DEFAULT_DARK, DEFAULT_LIGHT).dark.id).toBe(DEFAULT_DARK);
	});
});

test('themeGroups keeps the table order and filters by scheme', () => {
	expect(themeGroups().map((group) => group.family)).toEqual(['', 'Tokyo Night', 'Catppuccin']);
	const light = themeGroups('light').flatMap((group) => group.themes);
	expect(light.map((theme) => theme.id)).toEqual(['ehentai', 'tokyonight-day', 'catppuccin-latte']);
	expect(findTheme('ehentai', 'dark')).toBeUndefined();
});

test('property: activeThemes always resolves valid themes and parseSettings survives arbitrary corrupted JSON', () => {
	const ids = ['system', '', 'removed', '__proto__', ...THEMES.map((t) => t.id)];
	forAll(
		'active-themes',
		(rng) => ({ choice: rng.pick(ids), dark: rng.pick(ids), light: rng.pick(ids) }),
		({ choice, dark, light }) => {
			const pair = activeThemes(choice, dark, light);
			expect(findTheme(pair.dark.id)).toBeDefined();
			expect(findTheme(pair.light.id)).toBeDefined();
			if (choice !== 'system' && findTheme(choice)) {
				expect(pair.dark.id).toBe(choice);
				expect(pair.light.id).toBe(choice);
			} else {
				expect(pair.dark.scheme).toBe('dark');
				expect(pair.light.scheme).toBe('light');
			}
		},
		{ runs: 200 }
	);

	const payloads = [
		null, '', '{', '[]', 'null', '123', '"str"',
		'{"mode":"bad","pageSize":999,"webtoonWidth":99999,"webtoon":[true,false]}',
		'{"webtoon":{"0":true,"-1":true,"abc":true,"42":true,"7":"yes"}}',
		'{"sort":"ns:","order":"sideways","theme":"nonexistent","darkTheme":"ehentai","lightTheme":"exhentai"}'
	];
	forAll(
		'settings-corrupt-json',
		(rng) =>
			rng.bool(0.5)
				? rng.pick(payloads)
				: rng.string(0, 40, '{}[]:,"0123456789truefalsn\\-_abcdef'),
		(raw) => {
			const parsed = parseSettings(raw);
			expect(['paged', 'scroll']).toContain(parsed.mode);
			expect(['rtl', 'ltr']).toContain(parsed.direction);
			expect(['screen', 'width']).toContain(parsed.fit);
			expect(['auto', 'original']).toContain(parsed.quality);
			expect(typeof parsed.upscale).toBe('boolean');
			expect(isUpscalePrefetch(parsed.upscalePrefetch)).toBe(true);
			expect(['grid', 'list']).toContain(parsed.view);
			expect(['system', 'on', 'off']).toContain(parsed.motion);
			expect(isPageSize(parsed.pageSize)).toBe(true);
			expect(parsed.webtoonWidth).toBeGreaterThanOrEqual(WEBTOON_WIDTH.min);
			expect(parsed.webtoonWidth).toBeLessThanOrEqual(WEBTOON_WIDTH.max);
			expect(findTheme(parsed.darkTheme, 'dark')).toBeDefined();
			expect(findTheme(parsed.lightTheme, 'light')).toBeDefined();
			for (const [k, v] of Object.entries(parsed.webtoon)) {
				expect(Number(k)).toBeGreaterThan(0);
				expect(typeof v).toBe('boolean');
			}
		},
		{ runs: 250, shrink: (v) => (v === null ? [] : shrinkString(v)) }
	);

	// WEB-6 / WEB-4：localStorage.setItem 抛 QuotaExceededError 时 save() 不抛异常。
	vi.stubGlobal('localStorage', {
		getItem: () => null,
		setItem: () => {
			throw new DOMException('Quota exceeded', 'QuotaExceededError');
		}
	});
	try {
		expect(() => settings().save()).not.toThrow();
	} finally {
		vi.unstubAllGlobals();
	}
});

/** WCAG 2 的对比度，测试里检查各套配色的文字是否看得清。 */
function contrast(a: string, b: string): number {
	const [x, y] = [luminance(a), luminance(b)].sort((p, q) => q - p);
	return (x + 0.05) / (y + 0.05);
}

function luminance(hex: string): number {
	const channels = [1, 3, 5].map((i) => parseInt(hex.slice(i, i + 2), 16) / 255);
	const [r, g, b] = channels.map((c) => (c <= 0.04045 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4));
	return 0.2126 * r + 0.7152 * g + 0.0722 * b;
}
