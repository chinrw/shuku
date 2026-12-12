import { describe, expect, it } from 'vitest';
import tagTerms from '../../../crates/shuku-index/tests/tag-terms.tsv?raw';
import { forAll, shrinkString } from './prop.test-util';
import {
	addTerm,
	completeTerm,
	completeWord,
	lastTerm,
	lastWord,
	stripTrailingSeparator,
	tagTerm
} from './query';

describe('tagTerm', () => {
	it('uses the Rust parser’s exact tag syntax on clicks and completions', () => {
		for (const line of tagTerms.trim().split(/\r?\n/)) {
			const [name, term] = line.split('\t');
			const colon = name.indexOf(':');
			expect(tagTerm(name.slice(0, colon), name.slice(colon + 1))).toBe(term);
			expect(completeTerm('-a', name)).toBe('-' + term + ', ');
			expect(completeWord('book a', name)).toBe('book, ' + term + ', ');
		}
	});

	it('quotes namespaced tags for an exact match', () => {
		expect(tagTerm('artist', 'Alpha, Beta')).toBe('"artist:Alpha, Beta"');
	});

	it('uses the bare value when the tag has no namespace', () => {
		expect(tagTerm('', '独立')).toBe('"独立"');
	});

	it('escapes quotes inside the quoted term', () => {
		expect(tagTerm('title', 'say "hi"')).toBe('"title:say \\"hi\\""');
	});

	it('escapes wildcard characters and backslashes so the tag matches literally', () => {
		expect(tagTerm('artist', 'foo_bar')).toBe('"artist:foo\\_bar"');
		expect(tagTerm('', 'a*b%c?d\\e')).toBe('"a\\*b\\%c\\?d\\\\e"');
	});
});

describe('lastTerm', () => {
	it('takes the text after the last comma outside quotes', () => {
		expect(lastTerm('"artist:a, b", -fem')).toEqual({
			head: '"artist:a, b",',
			text: 'fem',
			excluded: true,
			done: false
		});
	});

	it('treats the whole input as one term when there is no comma', () => {
		expect(lastTerm('  "lang')).toEqual({ head: '', text: 'lang', excluded: false, done: false });
	});

	it('marks quoted and $-terminated terms as done', () => {
		expect(lastTerm('a, "artist:b"').done).toBe(true);
		expect(lastTerm('artist:b$').done).toBe(true);
		expect(lastTerm('"').done).toBe(false);
	});

	it('treats escaped quotes, commas and markers as plain characters', () => {
		expect(lastTerm('"artist:a\\", b')).toEqual({
			head: '',
			text: 'artist:a", b',
			excluded: false,
			done: false
		});
		expect(lastTerm('a\\,b')).toEqual({ head: '', text: 'a,b', excluded: false, done: false });
		expect(lastTerm('"artist:foo\\_"').done).toBe(true);
		expect(lastTerm('"artist:foo\\_').text).toBe('artist:foo_');
		expect(lastTerm('artist:b\\$').done).toBe(false);
		expect(lastTerm('"artist:b\\"').done).toBe(false);
		expect(lastTerm('"artist:b\\\\"').done).toBe(true);
	});
});

describe('lastWord', () => {
	it('takes the word after the last space of the last term', () => {
		expect(lastWord('"artist:a", big -lo')).toEqual({
			before: '"artist:a", big',
			text: 'lo',
			excluded: true
		});
	});

	it('is null without a space, for quoted or finished terms and after a trailing space', () => {
		expect(lastWord('a, lo')).toBeNull();
		expect(lastWord('"long ha')).toBeNull();
		expect(lastWord('alpha "long ha')).toBeNull();
		expect(lastWord('- "long ha')).toBeNull();
		expect(lastWord('alpha lo$')).toBeNull();
		expect(lastWord('alpha lo ')).toBeNull();
		// WEB-5a：偶数个反斜杠后面的引号未被转义，不能拆空格；奇数个反斜杠转义了引号，可以拆。
		expect(lastWord('\\\\"foo bar')).toBeNull();
		expect(lastWord('\\\\\\\\"foo bar')).toBeNull();
		expect(lastWord('\\"foo bar')).toEqual({ before: '\\"foo', text: 'bar', excluded: false });
	});
});

describe('completeWord', () => {
	it('turns the space before the word into a separator', () => {
		expect(completeWord('alpha lo', 'long hair')).toBe('alpha, "long hair", ');
		expect(completeWord('x, alpha -lo', 'long hair')).toBe('x, alpha, -"long hair", ');
		// 末尾孤立反斜杠必须补全为 \\，免得把新插入的逗号分隔符转义掉。
		expect(completeWord('foo\\ bar', 'long hair')).toBe('foo\\\\, "long hair", ');
	});
});

describe('completeTerm', () => {
	it('replaces the last term and keeps the exclusion mark', () => {
		expect(completeTerm('"artist:a", -fem', 'female:glasses')).toBe(
			'"artist:a", -"female:glasses", '
		);
	});

	it('completes the first term', () => {
		expect(completeTerm('alp', 'artist:alpha')).toBe('"artist:alpha", ');
	});

	it('escapes the picked tag so the completed term is done and round-trips', () => {
		const completed = completeTerm('foo', 'artist:foo_bar');
		expect(completed).toBe('"artist:foo\\_bar", ');
		expect(lastTerm(completed.trimEnd().replace(/,$/, '')).done).toBe(true);
	});
});

describe('stripTrailingSeparator', () => {
	it('removes a real trailing separator', () => {
		expect(stripTrailingSeparator('a, b, ')).toBe('a, b');
	});

	it('keeps an escaped comma', () => {
		expect(stripTrailingSeparator('artist:foo\\,')).toBe('artist:foo\\,');
	});

	it('keeps a comma inside quotes', () => {
		expect(stripTrailingSeparator('"x, y",')).toBe('"x, y"');
		expect(stripTrailingSeparator('"artist:a,')).toBe('"artist:a,');
	});

	it('returns an empty string for blank input', () => {
		expect(stripTrailingSeparator('')).toBe('');
		expect(stripTrailingSeparator('  ')).toBe('');
	});
});

describe('addTerm', () => {
	it('appends an exact tag term after a comma', () => {
		expect(addTerm('foo, ', 'artist:alpha')).toBe('foo, "artist:alpha"');
	});

	it('starts a new query when the input is empty', () => {
		expect(addTerm('  ', 'artist:alpha')).toBe('"artist:alpha"');
	});

	it('doubles a lone trailing backslash so it cannot escape the new separator', () => {
		expect(addTerm('artist:foo\\', 'language:chinese')).toBe(
			'artist:foo\\\\, "language:chinese"'
		);
	});

	it('leaves an already escaped trailing backslash alone', () => {
		expect(addTerm('artist:foo\\\\', 'language:chinese')).toBe(
			'artist:foo\\\\, "language:chinese"'
		);
	});

	it('keeps an escaped trailing comma as part of the term', () => {
		expect(addTerm('artist:foo\\,', 'language:chinese')).toBe(
			'artist:foo\\,, "language:chinese"'
		);
	});
});

describe('query properties', () => {
	const ALPHABET = 'abc\\",- $*%?_ 中文:';

	function hasUnescapedQuoteRef(text: string): boolean {
		let backslashes = 0;
		for (const ch of text) {
			if (ch === '\\') {
				backslashes++;
			} else if (ch === '"') {
				if (backslashes % 2 === 0) return true;
				backslashes = 0;
			} else {
				backslashes = 0;
			}
		}
		return false;
	}

	it('property: tagTerm round-trips arbitrary namespaces and values through lastTerm', () => {
		forAll(
			'tag-term-roundtrip',
			(rng) => ({
				ns: rng.bool(0.5) ? '' : rng.string(1, 6, 'artist中文_'),
				val: rng.string(1, 16, ALPHABET)
			}),
			({ ns, val }) => {
				const encoded = tagTerm(ns, val);
				const parsed = lastTerm(encoded);
				const expected = ns ? `${ns}:${val}` : val;
				expect(parsed.head).toBe('');
				expect(parsed.excluded).toBe(false);
				expect(parsed.done).toBe(true);
				// lastTerm 仅剥离前导引号，闭合引号留在 text 末尾。
				expect(parsed.text).toBe(`${expected}"`);
			},
			{ runs: 300 }
		);
	});

	it('property: addTerm, completeTerm, lastWord and completeWord keep separator and quote invariants', () => {
		const UNQUOTED = 'abc\\,- $*%?_ 中文:';
		forAll(
			'query-combinators',
			(rng) => ({
				// addTerm 测试带合法前导词（含末尾孤立反斜杠、转义逗号与引号词）。
				balanced: rng.array(0, 3, (r) =>
					r.bool(0.5) ? tagTerm('', r.string(1, 8, ALPHABET)) : r.string(1, 8, UNQUOTED)
				).join(', '),
				input: rng.string(0, 20, ALPHABET),
				tag: rng.string(1, 14, ALPHABET)
			}),
			({ balanced, input, tag }) => {
				const added = addTerm(balanced, tag);
				const addedTail = lastTerm(added);
				expect(addedTail.done).toBe(true);
				expect(addedTail.text).toBe(`${tag}"`);

				const completed = completeTerm(input, tag);
				expect(completed.endsWith(', ')).toBe(true);
				// 任意合法前导下替换最后一个词条后，补全结果应完整收尾。
				const completedBalanced = completeTerm(balanced, tag);
				const completedParsed = lastTerm(stripTrailingSeparator(completedBalanced));
				expect(completedParsed.done).toBe(true);
				expect(completedParsed.text).toBe(`${tag}"`);

				const word = lastWord(input);
				if (word !== null) {
					const term = lastTerm(input);
					const rest = input.slice(term.head.length).trim();
					expect(term.done).toBe(false);
					expect(hasUnescapedQuoteRef(rest)).toBe(false);
					const completedW = completeWord(input, tag);
					expect(completedW.endsWith(', ')).toBe(true);
					const cwParsed = lastTerm(stripTrailingSeparator(completedW));
					expect(cwParsed.done).toBe(true);
					expect(cwParsed.text).toBe(`${tag}"`);
					expect(cwParsed.excluded).toBe(word.excluded);
				}
			},
			{
				runs: 300,
				shrink: ({ balanced, input, tag }) =>
					[...shrinkString(input)].map((i) => ({ balanced, input: i, tag }))
			}
		);
	});
});
