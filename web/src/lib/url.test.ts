import { describe, expect, it } from 'vitest';
import { forAll, shrinkString } from './prop.test-util';
import { httpUrl, safeNext } from './url';

describe('httpUrl', () => {
	it('keeps http and https links', () => {
		expect(httpUrl('https://example.com/g/1')).toBe('https://example.com/g/1');
		expect(httpUrl('http://example.com')).toBe('http://example.com/');
	});

	it('rejects other schemes and text that is not a url', () => {
		expect(httpUrl('javascript:alert(1)')).toBeNull();
		expect(httpUrl(' JavaScript:alert(1)')).toBeNull();
		expect(httpUrl('data:text/html,hi')).toBeNull();
		expect(httpUrl('example.com/g/1')).toBeNull();
	});

	it('property: accepts a string if and only if it parses as http or https', () => {
		const schemes = [
			'http://', 'https://', 'HTTP://', 'HtTpS://', 'javascript:', 'JaVaScRiPt:',
			'vbscript:', 'data:', 'file://', 'blob:', 'ftp://', ' ', '\t', '\n', ''
		];
		const tails = ['example.com/g/1', '127.0.0.1:3002/a?x=1#h', 'alert(1)', 'not a url', ''];
		forAll(
			'http-url',
			(rng) => `${rng.pick(schemes)}${rng.pick(schemes)}${rng.pick(tails)}`,
			(raw) => {
				const out = httpUrl(raw);
				if (out !== null) {
					const parsed = new URL(out);
					expect(['http:', 'https:']).toContain(parsed.protocol);
				} else if (URL.canParse(raw)) {
					expect(['http:', 'https:']).not.toContain(new URL(raw).protocol);
				}
			},
			{ runs: 300, shrink: shrinkString }
		);
	});
});

describe('safeNext (WEB-1)', () => {
	const origin = 'https://shuku.example';

	it.each([
		['/', '/'],
		['/a/7/read', '/a/7/read'],
		['/a/7?q=foo&p=2#top', '/a/7?q=foo&p=2#top'],
		['/?q=a%5Cb', '/?q=a%5Cb'],
		['//evil.com', '/'],
		['///evil.com', '/'],
		['/\\evil.com', '/'],
		['/\t/evil.com', '/'],
		['/\r/evil.com', '/'],
		['/\n/evil.com', '/'],
		['/..//evil.com', '/'],
		['/a/..//evil.com', '/'],
		['https://evil.com/a', '/'],
		['javascript:alert(1)', '/'],
		['', '/'],
		[null, '/']
	])('sanitizes %j -> %j', (raw, expected) => {
		expect(safeNext(raw, origin)).toBe(expected);
	});

	it('property: output is always a clean same-origin path without open redirect', () => {
		const tokens = [
			'/', '//', '///', '\\', '/\\', '\t', '\n', '\r', '\x00', '..', '.', '@', ':',
			'evil.com', 'shuku.example', 'a', '7', '?q=1', '#x', 'https:', 'javascript:'
		];
		forAll(
			'safe-next',
			(rng) => rng.array(0, 6, (r) => r.pick(tokens)).join(''),
			(candidate) => {
				const out = safeNext(candidate, origin);
				expect(out.startsWith('/')).toBe(true);
				expect(out.startsWith('//')).toBe(false);
				expect(out.startsWith('/\\')).toBe(false);
				expect(/[\u0000-\u001f\u007f]/.test(out)).toBe(false);
				expect(new URL(out, origin).origin).toBe(origin);
			},
			{ runs: 400, shrink: shrinkString }
		);
	});
});
