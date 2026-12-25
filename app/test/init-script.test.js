import assert from 'node:assert/strict';
import fs from 'node:fs';
import { test } from 'node:test';
import vm from 'node:vm';

const INIT_SCRIPT_URL = new URL('../src-tauri/src/init_script.js', import.meta.url);
const LIB_RS_URL = new URL('../src-tauri/src/lib.rs', import.meta.url);
const INIT_SCRIPT_SOURCE = fs.readFileSync(INIT_SCRIPT_URL, 'utf8').trim().replace(/;$/, '');

function runInitScript({
	home = 'http://tauri.localhost/index.html',
	android = true,
	href = 'http://nas:3002/',
	initialState = null,
	initialSession = {},
	throwOnSessionStorage = false
}) {
	const currentUrl = new URL(href);
	let state = initialState;
	const rawPushCalls = [];
	const rawReplaceCalls = [];
	const sessionMap = new Map(Object.entries(initialSession));

	const location = {
		get origin() {
			return currentUrl.origin;
		},
		get pathname() {
			return currentUrl.pathname;
		},
		get search() {
			return currentUrl.search;
		},
		get hash() {
			return currentUrl.hash;
		}
	};

	const history = {
		get state() {
			return state;
		},
		pushState(...args) {
			rawPushCalls.push({ arity: args.length, args });
			state = args[0];
			if (args.length > 2 && typeof args[2] === 'string') {
				const next = new URL(args[2], currentUrl);
				currentUrl.pathname = next.pathname;
				currentUrl.search = next.search;
				currentUrl.hash = next.hash;
			}
		},
		replaceState(...args) {
			rawReplaceCalls.push({ arity: args.length, args });
			state = args[0];
			if (args.length > 2 && typeof args[2] === 'string') {
				const next = new URL(args[2], currentUrl);
				currentUrl.pathname = next.pathname;
				currentUrl.search = next.search;
				currentUrl.hash = next.hash;
			}
		}
	};

	const sessionStorage = throwOnSessionStorage
		? {
			getItem() {
				throw new Error('SecurityError');
			},
			setItem() {
				throw new Error('SecurityError');
			}
		}
		: {
			getItem: (key) => (sessionMap.has(key) ? sessionMap.get(key) : null),
			setItem: (key, value) => sessionMap.set(key, String(value))
		};

	const windowObj = {};
	const context = vm.createContext({
		URL,
		Object,
		decodeURIComponent,
		encodeURIComponent,
		location,
		history,
		sessionStorage,
		window: windowObj
	});

	const wrapped = `(${INIT_SCRIPT_SOURCE})(${JSON.stringify(home)},${JSON.stringify(android)});`;
	vm.runInContext(wrapped, context);

	return {
		window: windowObj,
		location,
		history,
		currentUrl,
		sessionMap,
		rawPushCalls,
		rawReplaceCalls
	};
}

test('lib.rs embeds init_script.js verbatim without divergence', () => {
	const libRs = fs.readFileSync(LIB_RS_URL, 'utf8');
	assert.match(libRs, /include_str!\("init_script\.js"\)/);
});

test('launcher origin exposes frozen shukuApp without mutating history or sessionStorage', () => {
	const androidRun = runInitScript({
		home: 'http://tauri.localhost/index.html',
		android: true,
		href: 'http://tauri.localhost/index.html?from=http%3A%2F%2Fnas%3A3002%2F'
	});
	assert.deepEqual({ ...androidRun.window.shukuApp }, {
		home: 'http://tauri.localhost/index.html',
		android: true,
		offline: true
	});
	assert.equal(Object.isFrozen(androidRun.window.shukuApp), true);
	assert.equal(androidRun.rawReplaceCalls.length, 0);
	assert.equal(androidRun.sessionMap.size, 0);

	const desktopRun = runInitScript({
		home: 'tauri://localhost/index.html',
		android: false,
		href: 'tauri://localhost/index.html'
	});
	assert.deepEqual({ ...desktopRun.window.shukuApp }, {
		home: 'tauri://localhost/index.html',
		android: false,
		offline: false
	});
});

test('external third-party origin without Shuku context never receives window.shukuApp', () => {
	const res = runInitScript({
		href: 'https://example.org/gallery/123#section'
	});
	assert.equal(res.window.shukuApp, undefined);
	assert.equal(res.rawReplaceCalls.length, 0);
	assert.equal(res.sessionMap.size, 0);
});

test('INV-OFF-4: extracts _shuku_server, strips only internal hash param, preserves token, and wraps history arity', () => {
	const res = runInitScript({
		href: 'http://nas:3002/login?next=%2Fs%2F2#token=dev_tok&_shuku_server=srv%201&keep=1',
		initialState: { existing: 42 },
		initialSession: { 'shuku.serverId': 'stale-srv' }
	});

	assert.deepEqual({ ...res.window.shukuApp }, {
		home: 'http://tauri.localhost/index.html?server=srv%201',
		android: true,
		offline: true
	});
	assert.equal(Object.isFrozen(res.window.shukuApp), true);
	assert.equal(res.sessionMap.get('shuku.serverId'), 'srv 1');
	assert.equal(res.currentUrl.href, 'http://nas:3002/login?next=%2Fs%2F2#token=dev_tok&keep=1');
	assert.deepEqual({ ...res.history.state }, { existing: 42, __shukuServer: 'srv 1' });
	assert.equal(res.rawReplaceCalls.length, 1);

	// 2-argument pushState / replaceState must preserve exact arity (do not pass undefined URL).
	res.history.pushState({ page: 2 }, '');
	assert.equal(res.rawPushCalls.length, 1);
	assert.equal(res.rawPushCalls[0].arity, 2);
	assert.deepEqual({ ...res.rawPushCalls[0].args[0] }, { page: 2, __shukuServer: 'srv 1' });

	res.history.replaceState(null, '', '/a/5?p=1');
	assert.equal(res.rawReplaceCalls.length, 2);
	assert.equal(res.rawReplaceCalls[1].arity, 3);
	assert.deepEqual({ ...res.rawReplaceCalls[1].args[0] }, { __shukuServer: 'srv 1' });
	assert.equal(res.currentUrl.pathname + res.currentUrl.search, '/a/5?p=1');
});

test('malformed percent-encoding in _shuku_server never throws and falls back cleanly', () => {
	const withoutFallback = runInitScript({
		href: 'http://nas:3002/#_shuku_server=%E0%A4%A'
	});
	assert.equal(withoutFallback.window.shukuApp, undefined);

	const withSessionFallback = runInitScript({
		href: 'http://nas:3002/a/1#_shuku_server=%E0%A4%A',
		initialSession: { 'shuku.serverId': 'srv-2' }
	});
	assert.equal(
		withSessionFallback.window.shukuApp.home,
		'http://tauri.localhost/index.html?server=srv-2'
	);
	assert.equal(withSessionFallback.history.state.__shukuServer, 'srv-2');
});

test('falls back to history.state and sessionStorage across SPA/login reloads and survives SecurityError', () => {
	const fromState = runInitScript({
		home: 'tauri://localhost/index.html',
		android: false,
		href: 'http://nas:3002/a/9',
		initialState: { __shukuServer: 'from-state' },
		initialSession: { 'shuku.serverId': 'from-session' }
	});
	assert.deepEqual({ ...fromState.window.shukuApp }, {
		home: 'tauri://localhost/index.html?server=from-state',
		android: false,
		offline: false
	});
	assert.equal(fromState.sessionMap.get('shuku.serverId'), 'from-state');
	// Already stamped in history.state without hash hit -> no redundant replaceState.
	assert.equal(fromState.rawReplaceCalls.length, 0);

	const fromSession = runInitScript({
		href: 'http://nas:3002/',
		initialSession: { 'shuku.serverId': 'after-login' }
	});
	assert.equal(
		fromSession.window.shukuApp.home,
		'http://tauri.localhost/index.html?server=after-login'
	);
	assert.equal(fromSession.history.state.__shukuServer, 'after-login');

	const blockedStorage = runInitScript({
		href: 'http://nas:3002/#_shuku_server=srv-priv',
		throwOnSessionStorage: true
	});
	assert.equal(
		blockedStorage.window.shukuApp.home,
		'http://tauri.localhost/index.html?server=srv-priv'
	);
	assert.equal(blockedStorage.history.state.__shukuServer, 'srv-priv');
});
