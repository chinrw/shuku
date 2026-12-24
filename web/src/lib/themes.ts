/*
 * 网页端的全部配色。每套配色给出 app.css 里用到的全部颜色变量，由根布局写到 <html> 上，
 * 加一套配色只要在 THEMES 里加一项。
 *
 * ExHentai 深色和 E-Hentai 浅色取自 LRR 自带的两套主题；Tokyo Night 和 Catppuccin 用官方调色板，
 * 只有 Latte 的“新”和作者、社团、原作几种颜色在官方色的基础上调深，否则在浅底上看不清。
 * themes.test.ts 检查每套配色的文字对比度。
 *
 * DARK_BASE and LIGHT_BASE keep the LRR originals (graphite inherits from DARK_BASE). The exhentai and
 * ehentai entries override only the tokens that miss the readability floors in themes.test.ts.
 * Catppuccin Latte swaps base/mantle so cards sit above the page, and the dark Catppuccin flavors
 * lift raised to the surface0/surface1 midpoint so popovers separate from cards.
 */

export type Scheme = 'dark' | 'light';

export const TOKENS = [
	'bg', 'surface',
	// 比底色更深一层，控制台的侧栏、日志、进度条底槽和阅读器工具栏用。
	'sunken', 'raised', 'chip', 'chip-border',
	'fg', 'muted', 'faint', 'border', 'link', 'accent',
	// 主按钮、“新”角标这些用 accent、new、danger 填色的地方上面的字。浅色强调色上用深色字。
	'on-accent', 'new', 'danger', 'artist', 'group', 'parody'
] as const;

export type Token = (typeof TOKENS)[number];
type Palette = Record<Token, string>;

export interface Theme {
	id: string;
	label: string;
	/** 设置里按系列分组，空字符串不分组。 */
	family: string;
	scheme: Scheme;
	colors: Palette;
}

/** 跟随系统时默认的深色和浅色配色。 */
export const DEFAULT_DARK = 'exhentai';
export const DEFAULT_LIGHT = 'ehentai';

/** 基于基准色板做差量覆盖；未单独指定 `link` 时跟随 `accent`。 */
function derive(base: Palette, delta: Partial<Palette>): Palette {
	const colors = { ...base, ...delta };
	if (delta.accent && !delta.link) colors.link = delta.accent;
	return colors;
}

const DARK_BASE: Palette = {
	bg: '#34353b', surface: '#43464e', sunken: '#2b2c31', raised: '#4b4f57',
	chip: '#4f535b', 'chip-border': '#6d7179', fg: '#dddddd', muted: '#a6a9ae',
	faint: '#7c8087', border: '#50545c', link: '#3b97ea', accent: '#3b97ea',
	'on-accent': '#ffffff', new: '#e8833a', danger: '#f87171',
	artist: '#22a7f0', group: '#36d7b7', parody: '#d2527f'
};

const LIGHT_BASE: Palette = {
	bg: '#e3e0d1', surface: '#edebdf', sunken: '#d6d1bd', raised: '#f2efdf',
	chip: '#f2efdf', 'chip-border': '#806769', fg: '#5c0d11', muted: '#806769',
	faint: '#a8999a', border: '#cfcab6', link: '#9b4e03', accent: '#9b4e03',
	'on-accent': '#ffffff', new: '#c4561b', danger: '#b91c1c',
	artist: '#0f6ba8', group: '#0e7f69', parody: '#a8325e'
};

const TOKYO_DARK = derive(DARK_BASE, {
	bg: '#1a1b26', surface: '#292e42', sunken: '#16161e', raised: '#3b4261',
	chip: '#3b4261', 'chip-border': '#545c7e', fg: '#c0caf5', muted: '#a9b1d6',
	faint: '#737aa2', border: '#3b4261', accent: '#7aa2f7', 'on-accent': '#16161e',
	new: '#ff9e64', danger: '#f7768e', artist: '#7dcfff', group: '#73daca', parody: '#bb9af7'
});

/**
 * Catppuccin 深色三版的官方调色板映射：
 * `[base, mantle, crust, surface0, surface1, surface2, overlay1, subtext0, text, blue, peach, red, sapphire, teal, pink]`
 */
type CatppuccinTuple = readonly [
	string, string, string, string, string, string, string, string,
	string, string, string, string, string, string, string
];

/** Per-channel midpoint of two #rrggbb colors, rounded half up. */
function midpoint(a: string, b: string): string {
	const channel = (color: string, i: number) => parseInt(color.slice(i, i + 2), 16);
	return '#' + [1, 3, 5]
		.map((i) => Math.round((channel(a, i) + channel(b, i)) / 2).toString(16).padStart(2, '0'))
		.join('');
}

function catppuccinDark(p: CatppuccinTuple): Palette {
	const [
		base, mantle, crust, surface0, surface1, surface2, overlay1, subtext0,
		text, blue, peach, red, sapphire, teal, pink
	] = p;
	return {
		bg: base, surface: surface0, sunken: mantle, raised: midpoint(surface0, surface1),
		chip: surface1, 'chip-border': surface2, fg: text, muted: subtext0,
		faint: overlay1, border: surface1, link: blue, accent: blue,
		'on-accent': crust, new: peach, danger: red, artist: sapphire, group: teal, parody: pink
	};
}

const entry = (id: string, label: string, family: string, scheme: Scheme, colors: Palette): Theme => ({
	id, label, family, scheme, colors
});

export const THEMES: readonly Theme[] = [
	// White on the LRR blue is 3.09:1; use dark ink like graphite and Tokyo Night, and lift the
	// link, namespace, danger and muted colors that fall under 3:1 (4:1 for muted) on raised and chip.
	entry('exhentai', 'ExHentai 深色', '', 'dark', derive(DARK_BASE, {
		muted: '#b4b7bc', link: '#7dbbf3', 'on-accent': '#0f1b2a', danger: '#fb8c8c',
		artist: '#5fc0f5', parody: '#ea8db0'
	})),
	// LRR muted is 3.90:1 on the page, white on "new" 4.47:1, and raised only 1.036x brighter than cards.
	entry('ehentai', 'E-Hentai 浅色', '', 'light', derive(LIGHT_BASE, {
		raised: '#f4f1e2', muted: '#735a5c', new: '#bb5219'
	})),
	entry('graphite', '石墨', '', 'dark', derive(DARK_BASE, {
		bg: '#1c1d20', surface: '#26272b', sunken: '#161719', raised: '#2f3035',
		chip: '#34353a', 'chip-border': '#55565c', fg: '#e6e6e6', muted: '#a3a3a8',
		faint: '#75767c', border: '#3a3b40', accent: '#f0a13a', 'on-accent': '#1c1d20',
		new: '#f97316', parody: '#e0608e'
	})),
	entry('tokyonight-night', 'Tokyo Night', 'Tokyo Night', 'dark', TOKYO_DARK),
	entry('tokyonight-storm', 'Tokyo Night Storm', 'Tokyo Night', 'dark', derive(TOKYO_DARK, {
		bg: '#24283b', sunken: '#1f2335', 'on-accent': '#1f2335'
	})),
	entry('tokyonight-moon', 'Tokyo Night Moon', 'Tokyo Night', 'dark', derive(TOKYO_DARK, {
		bg: '#222436', surface: '#2f334d', sunken: '#1e2030', 'on-accent': '#1e2030',
		fg: '#c8d3f5', accent: '#82aaff',
		new: '#ff966c', danger: '#ff757f', artist: '#86e1fc', group: '#4fd6be', parody: '#c099ff'
	})),
	entry('tokyonight-day', 'Tokyo Night Day', 'Tokyo Night', 'light', derive(LIGHT_BASE, {
		bg: '#e1e2e7', surface: '#e9e9ed', sunken: '#d0d5e3', raised: '#f3f3f6',
		chip: '#ececf0', 'chip-border': '#8990b3', fg: '#2e4f9e', muted: '#4f5d95',
		faint: '#848cb5', border: '#c4c8da', accent: '#2563c9',
		new: '#b15c00', danger: '#c64343', artist: '#007197', group: '#387068', parody: '#7847bd'
	})),
	// 官方的 peach、sapphire、teal、pink 在 base 上对比度不到 3，按原色相调深。
	entry('catppuccin-latte', 'Catppuccin Latte', 'Catppuccin', 'light', derive(LIGHT_BASE, {
		bg: '#e6e9ef', surface: '#eff1f5', sunken: '#dce0e8', raised: '#f7f8fa',
		chip: '#e6e9ef', 'chip-border': '#9ca0b0', fg: '#4c4f69', muted: '#5c5f77',
		faint: '#8c8fa1', border: '#ccd0da', accent: '#1e66f5', 'on-accent': '#ffffff',
		new: '#c94f06', danger: '#d20f39', artist: '#13707f', group: '#0f6e73', parody: '#b3348f'
	})),
	// Official subtext0 is 3.71:1 on raised and red 2.70:1 on chip; use the official subtext1 and maroon.
	entry('catppuccin-frappe', 'Catppuccin Frappé', 'Catppuccin', 'dark', derive(catppuccinDark([
		'#303446', '#292c3c', '#232634', '#414559', '#51576d', '#626880', '#838ba7', '#a5adce',
		'#c6d0f5', '#8caaee', '#ef9f76', '#e78284', '#85c1dc', '#81c8be', '#f4b8e4'
	]), { muted: '#b5bfe2', danger: '#ea999c' })),
	entry('catppuccin-macchiato', 'Catppuccin Macchiato', 'Catppuccin', 'dark', catppuccinDark([
		'#24273a', '#1e2030', '#181926', '#363a4f', '#494d64', '#5b6078', '#8087a2', '#a5adcb',
		'#cad3f5', '#8aadf4', '#f5a97f', '#ed8796', '#7dc4e4', '#8bd5ca', '#f5bde6'
	])),
	entry('catppuccin-mocha', 'Catppuccin Mocha', 'Catppuccin', 'dark', catppuccinDark([
		'#1e1e2e', '#181825', '#11111b', '#313244', '#45475a', '#585b70', '#7f849c', '#a6adc8',
		'#cdd6f4', '#89b4fa', '#fab387', '#f38ba8', '#74c7ec', '#94e2d5', '#f5c2e7'
	]))
];

/** 设置里的“配色”：跟随系统，或者固定用某一套。 */
export type ThemeChoice = 'system' | string;

export function findTheme(id: string, scheme?: Scheme): Theme | undefined {
	return THEMES.find((theme) => theme.id === id && (!scheme || theme.scheme === scheme));
}

/** 按设置和系统的深浅色决定当前用哪一套。找不到的编号（例如删掉了的配色）退回默认。 */
export function activeThemes(
	choice: ThemeChoice,
	dark: string,
	light: string
): { dark: Theme; light: Theme } {
	const fixed = choice === 'system' ? undefined : findTheme(choice);
	return {
		dark: fixed ?? findTheme(dark, 'dark') ?? findTheme(DEFAULT_DARK)!,
		light: fixed ?? findTheme(light, 'light') ?? findTheme(DEFAULT_LIGHT)!
	};
}

/** 设置页的选项，按系列分组，保持 THEMES 里的顺序。 */
export function themeGroups(scheme?: Scheme): { family: string; themes: Theme[] }[] {
	const groups: { family: string; themes: Theme[] }[] = [];
	for (const theme of THEMES) {
		if (scheme && theme.scheme !== scheme) continue;
		const last = groups.at(-1);
		if (last?.family === theme.family) last.themes.push(theme);
		else groups.push({ family: theme.family, themes: [theme] });
	}
	return groups;
}

/**
 * app.html 里的内联脚本在网页端的代码加载前读这一项，把上次的配色先套上，免得打开时闪一下默认色。
 * 内容是跟随系统时深色和浅色各用的那一套；固定配色时两项相同。
 */
const BOOT_KEY = 'shuku.theme';

export function applyTheme(theme: Theme, pair: { dark: Theme; light: Theme }) {
	const root = document.documentElement;
	root.dataset.theme = theme.id;
	root.dataset.scheme = theme.scheme;
	root.style.colorScheme = theme.scheme;
	for (const token of TOKENS) root.style.setProperty(`--${token}`, theme.colors[token]);
	// app.html 里按系统深浅色各有一个 theme-color，选了固定配色时两个都换成它的底色。
	for (const meta of document.querySelectorAll('meta[name="theme-color"]')) {
		const scheme = meta.getAttribute('media')?.includes('light') ? 'light' : 'dark';
		meta.setAttribute('content', pair[scheme].colors.bg);
	}
	try {
		const boot = (entry: Theme) => ({ id: entry.id, scheme: entry.scheme, colors: entry.colors });
		localStorage.setItem(BOOT_KEY, JSON.stringify({ dark: boot(pair.dark), light: boot(pair.light) }));
	} catch {
		// 存不下（隐私模式）时只是下次打开会闪一下。
	}
}
