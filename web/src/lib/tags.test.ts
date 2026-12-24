import { describe, expect, it } from 'vitest';
import { forAll } from './prop.test-util';
import { parseTags } from './libraryUrl';
import {
	byline,
	canonicalNamespace,
	formatDate,
	namespaceClass,
	parseTagText,
	rowTags,
	tagLine,
	tagRows,
	tagText,
	titleLang
} from './tags';
import { httpUrl } from './url';

const item = {
	date_added: 1_700_000_000,
	source_url: 'https://example.com/g/1',
	tags: [
		{ namespace: '', values: ['独立标签'] },
		{ namespace: 'uploader', values: ['someone'] },
		{ namespace: 'group', values: ['サークル桜'] },
		{ namespace: 'other', values: ['full color'] },
		{ namespace: 'artist', values: ['三日月'] },
		{ namespace: 'timestamp', values: ['1600000000'] }
	]
};

describe('tagRows', () => {
	const rows = tagRows(item);

	it('sorts namespaces by name and merges bare tags into other, like LRR', () => {
		expect(rows.map((row) => row.label)).toEqual([
			'Artist',
			'Date Added',
			'Group',
			'Other',
			'Source',
			'Timestamp',
			'Uploader'
		]);
		expect(rows.find((row) => row.label === 'Other')?.values.map((value) => value.text)).toEqual([
			'独立标签',
			'full color'
		]);
	});

	it('links tags to an exact search and keeps the bare tag unprefixed', () => {
		const other = rows.find((row) => row.label === 'Other')!;
		expect(other.values[0].href).toBe(`/?t=${encodeURIComponent('独立标签')}`);
		expect(other.values[1].href).toBe(`/?q=${encodeURIComponent('"other:full color"')}`);
	});

	it('names each real tag in lower case so it can be saved', () => {
		const other = rows.find((row) => row.label === 'Other')!;
		expect(other.values.map((value) => value.tag)).toEqual(['独立标签', 'other:full color']);
	});

	it('shows times as deterministic YYYY-MM-DD dates and the source as an external link', () => {
		const date = formatDate(1_700_000_000);
		expect(date).toMatch(/^\d{4}-\d{2}-\d{2}$/);
		expect(formatDate(new Date(2026, 0, 5).getTime() / 1000)).toBe('2026-01-05');
		expect(rows.find((row) => row.label === 'Date Added')?.values).toEqual([
			{ text: date, href: null, external: false, tag: null }
		]);
		expect(rows.find((row) => row.label === 'Timestamp')?.values[0].text).toBe(
			formatDate(1_600_000_000)
		);
		expect(rows.find((row) => row.label === 'Source')?.values).toEqual([
			{
				text: 'https://example.com/g/1',
				href: 'https://example.com/g/1',
				external: true,
				tag: null
			}
		]);
	});

	it('adds https to a scheme-less source and drops unsafe schemes', () => {
		const rowsWith = (source_url: string) =>
			tagRows({ ...item, tags: [], source_url }).find((row) => row.label === 'Source')!.values[0];
		expect(rowsWith('example.com/g/2').href).toBe('https://example.com/g/2');
		expect(rowsWith('javascript:alert(1)').href).toBeNull();
	});

	it('renders nogalleryinehentai placeholder as non-clickable text while keeping source leads', () => {
		const sourceValues = tagRows({
			...item,
			source_url: 'nogalleryinehentai',
			tags: [{ namespace: 'source', values: ['NoGalleryInEHentai', 'example.org/gallery/99'] }]
		}).find((row) => row.label === 'Source')!.values;
		expect(sourceValues).toEqual([
			{ text: 'NoGalleryInEHentai', href: null, external: false, tag: null },
			{
				text: 'example.org/gallery/99',
				href: 'https://example.org/gallery/99',
				external: true,
				tag: null
			},
			{ text: 'nogalleryinehentai', href: null, external: false, tag: null }
		]);
	});
});

describe('tagLine', () => {
	it('lists values by namespace name and skips time namespaces', () => {
		expect(tagLine(item.tags).map((tag) => tag.text)).toEqual([
			'三日月',
			'サークル桜',
			'独立标签',
			'full color',
			'someone'
		]);
	});

	it('WEB-5b: preserves stable order when empty and other namespaces share sort key', () => {
		const aFirst = [
			{ namespace: '', values: ['bare'] },
			{ namespace: 'other', values: ['explicit'] }
		];
		const bFirst = [
			{ namespace: 'other', values: ['explicit'] },
			{ namespace: '', values: ['bare'] }
		];
		expect(tagLine(aFirst).map((t) => t.text)).toEqual(['bare', 'explicit']);
		expect(tagLine(bFirst).map((t) => t.text)).toEqual(['explicit', 'bare']);
	});
	it('sorts translated Chinese namespaces alongside canonical English keys and skips 时间戳', () => {
		const translated = [
			{ namespace: 'uploader', values: ['someone'] },
			{ namespace: '原作', values: ['蔚蓝档案'] },
			{ namespace: '团队', values: ['月光堂'] },
			{ namespace: '女性', values: ['眼镜'] },
			{ namespace: '艺术家', values: ['三日月'] },
			{ namespace: '时间戳', values: ['1600000000'] }
		];
		expect(tagLine(translated)).toEqual([
			{ text: '三日月', namespace: '艺术家' },
			{ text: '眼镜', namespace: '女性' },
			{ text: '月光堂', namespace: '团队' },
			{ text: '蔚蓝档案', namespace: '原作' },
			{ text: 'someone', namespace: 'uploader' }
		]);
	});
});

describe('canonicalNamespace and namespaceClass', () => {
	it('normalizes case and EhTagTranslation Chinese namespace aliases', () => {
		expect(canonicalNamespace('Artist')).toBe('artist');
		expect(canonicalNamespace('艺术家')).toBe('artist');
		expect(canonicalNamespace('团队')).toBe('group');
		expect(canonicalNamespace('原作')).toBe('parody');
		expect(canonicalNamespace('其他')).toBe('other');
		expect(canonicalNamespace('时间戳')).toBe('timestamp');
		expect(canonicalNamespace('circle')).toBe('circle');
	});

	it('uses the LRR colors for artist, group or circle, parody or series, and Chinese aliases', () => {
		expect(namespaceClass('Artist')).toBe('ns-artist');
		expect(namespaceClass('艺术家')).toBe('ns-artist');
		expect(namespaceClass('circle')).toBe('ns-group');
		expect(namespaceClass('团队')).toBe('ns-group');
		expect(namespaceClass('series')).toBe('ns-parody');
		expect(namespaceClass('原作')).toBe('ns-parody');
		expect(namespaceClass('female')).toBe('');
		expect(namespaceClass('女性')).toBe('');
	});
});

describe('titleLang', () => {
	it('returns ja when a title contains hiragana or katakana and undefined otherwise', () => {
		expect(titleLang('葬送のフリーレン')).toBe('ja');
		expect(titleLang('ブルーアーカイブ')).toBe('ja');
		expect(titleLang('葬送的芙莉莲')).toBeUndefined();
		expect(titleLang('One Piece')).toBeUndefined();
		expect(titleLang('')).toBeUndefined();
	});
});

describe('tag text', () => {
	it('writes namespaced tags the way LRR does', () => {
		expect(
			tagText([
				{ namespace: '', values: ['独立标签'] },
				{ namespace: 'artist', values: ['a', 'b'] }
			])
		).toBe('独立标签, artist:a, artist:b');
	});

	it('splits only on commas and drops empty items', () => {
		expect(parseTagText(' artist:a ,\nlanguage:中文,, title:你好，世界 ')).toEqual([
			'artist:a',
			'language:中文',
			'title:你好，世界'
		]);
		expect(parseTagText('  ')).toEqual([]);
		// 换行不是分隔符，原样交给服务端，由它拒绝。
		expect(parseTagText('artist:a\nb, c')).toEqual(['artist:a\nb', 'c']);
	});
});

describe('byline and rowTags', () => {
	const groups = [
		{ namespace: 'group', values: ['サークル桜'] },
		{ namespace: '', values: ['独立'] },
		{ namespace: 'artist', values: ['三日月', '鈴木'] },
		{ namespace: 'parody', values: ['original'] },
		{ namespace: 'date_added', values: ['1700000000'] }
	];

	it('puts artists before groups', () => {
		expect(byline(groups)).toBe('三日月 · 鈴木 · サークル桜');
		expect(byline([])).toBe('');
	});

	it('leaves artists, groups and dates out of the tag column', () => {
		expect(rowTags(groups, 5).map((tag) => tag.text)).toEqual(['独立', 'original']);
		expect(rowTags(groups, 1)).toHaveLength(1);
	});

	it('handles translated Chinese namespaces in byline and rowTags', () => {
		const translated = [
			{ namespace: '团队', values: ['月光堂'] },
			{ namespace: '女性', values: ['短发'] },
			{ namespace: '艺术家', values: ['三日月'] },
			{ namespace: '原作', values: ['原创'] },
			{ namespace: '时间戳', values: ['1700000000'] }
		];
		expect(byline(translated)).toBe('三日月 · 月光堂');
		expect(rowTags(translated, 5)).toEqual([
			{ text: '短发', namespace: '女性' },
			{ text: '原创', namespace: '原作' }
		]);
	});
});

describe('tag properties', () => {
	it('property: bare tag links survive URL decoding as a single exact filter, not a title query', () => {
		forAll(
			'bare-tag-link',
			(rng) => rng.string(1, 20, 'ABCcat中文 #&%?+=-*_"\\').trim() || 'cat',
			(value) => {
				const rows = tagRows({ ...item, tags: [{ namespace: '', values: [value] }] });
				const link = rows.find((row) => row.namespace === 'other')!.values[0];
				const { searchParams } = new URL(link.href!, 'http://shuku.local');
				expect(searchParams.has('q')).toBe(false);
				expect(parseTags(searchParams.getAll('t'))).toEqual([value.toLowerCase()]);
			}
		);
	});

	it('property: tagLine maintains non-decreasing group keys, stability, and skips time namespaces', () => {
		const namespaces = ['', 'other', 'artist', 'group', 'parody', 'female', 'date_added', 'timestamp', 'uploader'];
		forAll(
			'tag-line-order',
			(rng) =>
				rng.array(0, 14, (r) => ({
					namespace: r.pick(namespaces),
					values: r.array(1, 3, (rv) => `v${rv.int(0, 99)}`)
				})),
			(tagGroups) => {
				const line = tagLine(tagGroups);
				const key = (ns: string) => ns || 'other';
				for (let i = 0; i < line.length; i++) {
					expect(/^(date|time)/.test(line[i].namespace)).toBe(false);
					if (i > 0) expect(key(line[i - 1].namespace) <= key(line[i].namespace)).toBe(true);
				}
				// 等价键 "" 与 "other" 必须保持输入顺序（严格弱序稳定性）。
				const expectedOther = tagGroups
					.filter((g) => g.namespace === '' || g.namespace === 'other')
					.flatMap((g) => g.values);
				const actualOther = line
					.filter((t) => t.namespace === '' || t.namespace === 'other')
					.map((t) => t.text);
				expect(actualOther).toEqual(expectedOther);
			},
			{ runs: 250 }
		);
	});

	it('property: tagRows produces strictly sorted unique namespaces and only safe source hrefs', () => {
		const sources = [null, 'https://example.com/1', 'example.com/2', 'javascript:alert(1)', 'data:text/html,x', ''];
		const namespaces = ['', 'other', 'artist', 'source', 'date_added', 'timestamp'];
		forAll(
			'tag-rows',
			(rng) => ({
				date_added: rng.int(0, 2_000_000_000),
				source_url: rng.pick(sources),
				tags: rng.array(0, 8, (r) => ({
					namespace: r.pick(namespaces),
					values: [r.pick(['a', '1700000000', 'javascript:alert(1)', 'example.com/g/3'])]
				}))
			}),
			(entry) => {
				const rows = tagRows(entry);
				for (let i = 1; i < rows.length; i++) {
					expect(rows[i - 1].namespace < rows[i].namespace).toBe(true);
				}
				for (const row of rows) {
					for (const val of row.values) {
						if (val.external && val.href !== null) {
							expect(httpUrl(val.href)).toBe(val.href);
						}
					}
				}
			},
			{ runs: 200 }
		);
	});
});
