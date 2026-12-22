import { describe, expect, it } from 'vitest';
import { forAll } from '../lib/prop.test-util';
import { isNoStore, route } from './routes';

const origin = 'https://shuku.example.ts.net';
const get = (path: string, mode = 'cors') => ({ method: 'GET', mode, url: origin + path });

describe('route', () => {
	it('serves application navigations network first', () => {
		expect(route(get('/a/7/read?page=3', 'navigate'), origin)).toBe('navigate');
		expect(route(get('/login', 'navigate'), origin)).toBe('navigate');
	});

	it('caches page images and thumbnails only when the URL carries the content hash', () => {
		expect(route(get('/api/archives/7/pages/3?v=abc', 'no-cors'), origin)).toBe('page');
		expect(route(get('/api/archives/7/pages/3?v=abc&w=1080', 'no-cors'), origin)).toBe('page');
		expect(route(get('/api/archives/7/pages/3?v=abc&upscale=1', 'no-cors'), origin)).toBe('page');
		expect(route(get('/api/archives/7/pages/3?v=abc&w=1440&upscale=1', 'no-cors'), origin)).toBe('page');
		expect(route(get('/api/archives/7/pages/3/thumbnail?v=abc'), origin)).toBe('thumbnail');
		expect(route(get('/api/archives/7/thumbnail?v=abc'), origin)).toBe('thumbnail');
		expect(route(get('/api/archives/7/pages/3'), origin)).toBeNull();
		expect(route(get('/api/archives/7/pages/3?upscale=1'), origin)).toBeNull();
		expect(route(get('/api/archives/7/thumbnail'), origin)).toBeNull();
	});

	it('detects Cache-Control no-store directives accurately', () => {
		expect(isNoStore('no-store')).toBe(true);
		expect(isNoStore('private, no-store')).toBe(true);
		expect(isNoStore('NO-CACHE, No-Store, must-revalidate')).toBe(true);
		expect(isNoStore('private, max-age=31536000, immutable')).toBe(false);
		expect(isNoStore('no-store-custom')).toBe(false);
		expect(isNoStore('')).toBe(false);
		expect(isNoStore(null)).toBe(false);
	});

	it('keeps the reading and library JSON for offline use', () => {
		for (const path of [
			'/api/search?q=&sort=date',
			'/api/search?q=&sort=date&group_editions=false',
			'/api/recent',
			'/api/recent?group=series',
			'/api/recent?group=series&group_editions=false',
			'/api/categories',
			'/api/saved-tags',
			'/api/series/2',
			'/api/archives/7',
			'/api/archives/7/pages',
			'/api/archives/7/similar'
		])
			expect(route(get(path), origin), path).toBe('api');
	});

	it('leaves admin, editions, auth, server info, downloads and writes alone', () => {
		for (const path of [
			'/api/admin/status',
			'/api/editions',
			'/api/editions/7',
			'/api/auth',
			'/api/info',
			'/api/reading/changes?since=42',
			'/api/tags?q=a',
			'/api/archives/7/file',
			'/api/archives/7/metadata'
		])
			expect(route(get(path), origin), path).toBeNull();
		for (const method of ['GET', 'POST', 'PATCH', 'DELETE']) {
			expect(route({ method, mode: 'cors', url: `${origin}/api/editions` }, origin)).toBeNull();
			expect(route({ method, mode: 'cors', url: `${origin}/api/editions/7` }, origin)).toBeNull();
		}
		for (const path of ['/api/archives/7/file', '/api/admin/status'])
			expect(route(get(path, 'navigate'), origin)).toBeNull();
		expect(route({ method: 'PATCH', mode: 'cors', url: `${origin}/api/archives/7` }, origin)).toBeNull();
		expect(route({ method: 'POST', mode: 'navigate', url: `${origin}/login` }, origin)).toBeNull();
	});

	it('observes confirmed changes to the cached reading position', () => {
		for (const suffix of ['progress', 'finished'])
			expect(route({ method: 'PUT', mode: 'cors', url: `${origin}/api/archives/7/${suffix}` }, origin)).toBe('progress');
	});

	it('watches logout so the cached library can be dropped', () => {
		expect(route({ method: 'DELETE', mode: 'cors', url: `${origin}/api/auth/session` }, origin)).toBe(
			'logout'
		);
		expect(route({ method: 'POST', mode: 'cors', url: `${origin}/api/auth/session` }, origin)).toBeNull();
	});

	it('ignores other origins and treats the rest as the app shell', () => {
		expect(route(get('/api/recent'), 'https://other.example')).toBeNull();
		expect(route(get('/_app/immutable/entry/app.js'), origin)).toBe('static');
		expect(route(get('/manifest.webmanifest'), origin)).toBe('static');
	});

	it('property: enforces origin isolation, API never navigates, and strict caching whitelist', () => {
		const methods = ['GET', 'POST', 'PUT', 'PATCH', 'DELETE', 'HEAD'];
		const modes = ['cors', 'no-cors', 'navigate', 'same-origin'];
		const origins = [origin, 'https://evil.example', 'http://shuku.example.ts.net'];
		const paths = [
			'/api', '/api/admin/status', '/api/admin/tokens', '/api/editions', '/api/editions/7',
			'/api/auth', '/api/auth/session',
			'/api/info', '/api/batch', '/api/tags', '/api/search', '/api/recent', '/api/categories',
			'/api/saved-tags', '/api/series/42', '/api/archives/7', '/api/archives/7/pages',
			'/api/archives/7/similar', '/api/archives/7/file', '/api/archives/7/metadata',
			'/api/archives/7/progress', '/api/archives/7/finished', '/api/archives/7/pages/3',
			'/api/archives/7/thumbnail', '/api/archives/7/pages/3/thumbnail',
			'/a/7/read', '/login', '/_app/immutable/app.js'
		];
		const queries = ['', '?v=abc', '?v=abc&w=1080', '?v=abc&upscale=1', '?v=abc&w=1440&upscale=1', '?w=1080', '?upscale=1', '?q=test'];
		forAll(
			'sw-route',
			(rng) => ({
				method: rng.pick(methods),
				mode: rng.pick(modes),
				reqOrigin: rng.pick(origins),
				path: rng.pick(paths),
				query: rng.pick(queries)
			}),
			({ method, mode, reqOrigin, path, query }) => {
				const kind = route({ method, mode, url: `${reqOrigin}${path}${query}` }, origin);
				if (reqOrigin !== origin) {
					expect(kind).toBeNull();
					return;
				}
				if (path === '/api' || path.startsWith('/api/')) {
					expect(kind).not.toBe('navigate');
					expect(kind).not.toBe('static');
				}
				if (
					path.startsWith('/api/admin') ||
					path === '/api/editions' ||
					path.startsWith('/api/editions/') ||
					path === '/api/info' ||
					path === '/api/auth' ||
					path === '/api/batch' ||
					path.endsWith('/file') ||
					path.endsWith('/metadata')
				) {
					expect(kind).toBeNull();
				}
				if (kind === 'page' || kind === 'thumbnail') {
					expect(method).toBe('GET');
					expect(new URLSearchParams(query).has('v')).toBe(true);
				}
				if (kind === 'logout') {
					expect(method).toBe('DELETE');
					expect(path).toBe('/api/auth/session');
				}
				if (kind === 'progress') {
					expect(method).toBe('PUT');
					expect(path).toMatch(/^\/api\/archives\/\d+\/(?:progress|finished)$/);
				}
			},
			{ runs: 400 }
		);
	});
});
