// 服务器列表页：添加、编辑、删除服务器，选中后跳到那个服务器的网页端。服务器和令牌只存在
// 这台设备上（这个页面的 localStorage），服务器的页面是别的源，读不到。
import { bindServerContext, extractServerContext, fetchInfo, findServerByOrigin, normalizeUrl, openTarget, openUrlTarget, rememberPage, sanitizeLastUrl, serverBadgeTone, upsert } from './servers.js';

import { setupUpdates } from './updates.js';

const SERVERS_KEY = 'shuku.servers';
const CURRENT_KEY = 'shuku.current';
/** 启动时自动打开上次的服务器只做一次，从服务器返回这里时不再自动跳走。 */
const STARTED_KEY = 'shuku.started';
/** Short-lived, token-free recovery target if Android destroys MainActivity during OfflineActivity. */
const OFFLINE_RETURN_KEY = 'shuku.pendingOfflineReturn';
const OFFLINE_RETURN_TTL_MS = 30 * 60 * 1000;

const $ = (id) => /** @type {HTMLElement} */ (document.getElementById(id));
const field = (id) => /** @type {HTMLInputElement} */ ($(id));

/** @type {import('./servers.js').Server[]} */
let servers = JSON.parse(localStorage.getItem(SERVERS_KEY) ?? '[]');
let current = localStorage.getItem(CURRENT_KEY);
let editing = false;
/** 表单正在改的服务器，添加时为 `null`。 */
let formServer = null;
/** 表单里最后一次读到的服务器信息和对应的地址。 */
let checked = null;
// 新探测、换地址或离开表单后，旧请求都不能再改连接提示。
let checkVersion = 0;
/**
 * 正在确认在线、确认后就打开的服务器（启动时自动打开或者点了列表里的一项）。用户接着做了
 * 别的操作就作废，不从他手里跳走。
 */
let pendingOpen = null;
let opening = false;
let closingForm = false;
// Monotonic generation shared across server open/probe and offline flows to cancel stale continuations.
let navGeneration = 0;

// 表单的地址变更和提交可能同时等授权，两者共用一次系统对话框。
let permissionRequest;
function serverInfo(origin, interactive = false) {
	if (!window.shukuApp?.android) return fetchInfo(origin);
	return fetchInfo(origin, fetch, async () => {
		const ask = () => window.__TAURI__.core.invoke('plugin:lan|after_failure', { interactive });
		try {
			const result = interactive
				? await (permissionRequest ??= ask().finally(() => { permissionRequest = null; }))
				: await ask();
			return result.retry;
		} catch (error) {
			throw new Error(typeof error === 'string' ? error : error.message);
		}
	});
}

function persist() {
	localStorage.setItem(SERVERS_KEY, JSON.stringify(servers));
	if (current) localStorage.setItem(CURRENT_KEY, current);
	else localStorage.removeItem(CURRENT_KEY);
}

function savePendingOfflineReturn(serverId, rawUrl, origin) {
	try {
		const parsed = new URL(rawUrl);
		if (parsed.origin !== origin) return;
		if (parsed.searchParams.has('_shuku_open')) parsed.searchParams.delete('_shuku_open');
		const keptHash = parsed.hash
			.replace(/^#/, '')
			.split('&')
			.filter((part) => part && !part.startsWith('_shuku_server='));
		parsed.hash = keptHash.length ? `#${keptHash.join('&')}` : '';
		localStorage.setItem(
			OFFLINE_RETURN_KEY,
			JSON.stringify({ serverId, url: parsed.href, createdAt: Date.now() })
		);
	} catch {}
}

function clearPendingOfflineReturn() {
	localStorage.removeItem(OFFLINE_RETURN_KEY);
}

function consumePendingOfflineReturn() {
	const raw = localStorage.getItem(OFFLINE_RETURN_KEY);
	localStorage.removeItem(OFFLINE_RETURN_KEY);
	if (!raw) return null;
	try {
		const entry = JSON.parse(raw);
		if (!entry || typeof entry.serverId !== 'string' || typeof entry.url !== 'string') return null;
		if (typeof entry.createdAt !== 'number' || !Number.isFinite(entry.createdAt)) return null;
		const age = Date.now() - entry.createdAt;
		if (age > OFFLINE_RETURN_TTL_MS || age < -60_000) return null;
		const parsed = new URL(entry.url);
		const match = findServerByOrigin(servers, parsed.origin, entry.serverId, true);
		if (!match) return null;
		return { server: match, url: parsed.href };
	} catch {
		return null;
	}
}

function canHistoryBack() {
	return typeof history.back === 'function' && (history.length === undefined || history.length > 1);
}

async function open(server, { resumeUrl = null, generation = ++navGeneration } = {}) {
	if (opening || generation !== navGeneration) return;
	opening = true;
	pendingOpen = null;
	clearPendingOfflineReturn();
	current = server.id;
	persist();
	try {
		const freshAt = window.shukuApp?.android ? Date.now() : undefined;
		const target = resumeUrl
			? openUrlTarget(server, resumeUrl, freshAt)
			: openTarget(server, freshAt);
		// Arm a deferred history clear on Android before navigating normally: if the server
		// returns 503 or drops mid-load, the launcher stays in history so Back can recover;
		// once Shuku UI renders on `server.url`, MainActivity clears prior launcher/server entries.
		if (window.shukuApp?.android && window.__TAURI__?.core?.invoke) {
			await window.__TAURI__.core
				.invoke('plugin:nav|arm_history_clear', { origin: server.url })
				.catch(() => {});
			if (generation !== navGeneration) {
				opening = false;
				return;
			}
		}
		location.assign(bindServerContext(target, server.id));
	} catch {
		opening = false;
	}
}

function showList() {
	checkVersion++;
	$('form').hidden = true;
	$('list').hidden = false;
	$('toggle-edit').hidden = servers.length === 0;
	$('toggle-edit').textContent = editing ? '完成' : '编辑';
	const list = $('servers');
	list.replaceChildren(...servers.map(serverItem));
}

function serverItem(server) {
	const item = document.createElement('li');
	const button = document.createElement('button');
	button.type = 'button';
	button.className = server.id === current ? 'server current' : 'server';
	const badge = span('badge', Array.from(server.name.trim())[0] ?? '?');
	badge.dataset.tone = String(serverBadgeTone(server.name));
	badge.setAttribute('aria-hidden', 'true');
	const state = span('state', '正在连接…');
	const text = span('text');
	text.append(span('title', server.name), span('address', server.url), state);
	button.append(badge, text);
	if (editing) button.append(span('trailing', '修改'));
	else if (server.id === current) button.append(span('trailing', '当前'));
	let probeVersion = 0;
	// 打开前再确认一次在线：窗口跳到连不上的地址后只剩出错页，回不到这个列表。
	button.addEventListener('click', () => {
		if (editing) return showForm(server);
		const generation = ++navGeneration;
		const version = ++probeVersion;
		pendingOpen = server;
		button.disabled = true;
		state.className = 'state';
		state.textContent = '正在连接…';
		probe(server, state, true, () => version === probeVersion).then((online) => {
			button.disabled = false;
			if (online && pendingOpen === server && generation === navGeneration) {
				void open(server, { generation });
			}
		});
	});
	item.append(button);
	const initialVersion = ++probeVersion;
	void probe(server, state, false, () => initialVersion === probeVersion);
	return item;
}

/** 读服务器信息并显示在线状态，返回是否在线。 */
async function probe(server, state, interactive = false, isCurrent = () => true) {
	try {
		const info = await serverInfo(server.url, interactive);
		if (isCurrent()) {
			state.className = 'state online';
			state.textContent = `在线 · ${info.archives.toLocaleString('zh-CN')} 本`;
		}
		return true;
	} catch (error) {
		if (isCurrent()) {
			state.className = 'state offline';
			state.textContent = error.message;
		}
		return false;
	}
}

/** `crypto.randomUUID()` 只在安全上下文里有，`tauri://` 不一定算。 */
function newId() {
	return Date.now().toString(36) + Math.random().toString(36).slice(2);
}

function span(className, text = '') {
	const element = document.createElement('span');
	element.className = className;
	element.textContent = text;
	return element;
}

function showForm(server, { pushHistory = true } = {}) {
	checkVersion++;
	navGeneration++;
	pendingOpen = null;
	clearPendingOfflineReturn();
	$('offline-request').hidden = true;
	formServer = server;
	checked = null;
	$('list').hidden = true;
	$('form').hidden = false;
	$('back').hidden = servers.length === 0;
	$('form-title').textContent = server ? '修改服务器' : '添加服务器';
	field('url').value = server?.url ?? '';
	field('token').value = server?.token ?? '';
	field('name').value = server?.name ?? '';
	$('name').placeholder = '';
	$('token-field').hidden = !server?.token;
	$('remove').hidden = !server;
	$('remove').textContent = '删除这个服务器';
	delete $('remove').dataset.armed;
	$('status').hidden = true;
	if (pushHistory && servers.length > 0 && !history.state?.shukuLauncherForm) {
		history.pushState?.({ shukuLauncherForm: true }, '');
	}
	if (server) void check();
	else $('url').focus();
}

function leaveForm() {
	const hadFormHistory = Boolean(history.state?.shukuLauncherForm);
	showList();
	if (hadFormHistory && typeof history.back === 'function') {
		closingForm = true;
		history.back();
	}
}

/** 按表单里的地址读服务器信息，显示状态，需要令牌时露出令牌一栏。 */
async function check(interactive = false) {
	const version = ++checkVersion;
	let origin;
	try {
		origin = normalizeUrl(field('url').value);
	} catch (error) {
		setStatus(true, error.message, '');
		checked = null;
		return null;
	}
	if (checked?.origin === origin) return checked;
	setStatus(false, '正在连接…', '');
	try {
		const info = await serverInfo(origin, interactive);
		if (version !== checkVersion) return null;
		checked = { origin, info };
		setStatus(
			false,
			`已连上 Shuku ${info.version}`,
			`书库里 ${info.archives.toLocaleString('zh-CN')} 本。` +
				(info.require_token ? '这个服务器要求令牌。' : '这个服务器不要求令牌。')
		);
		$('token-field').hidden = !info.require_token && !$('token').value;
		// 自动名字随地址变，用户自己输入的名字保留；保存时用当前服务器名兜底。
		$('name').placeholder = info.name;
		return checked;
	} catch (error) {
		if (version !== checkVersion) return null;
		checked = null;
		setStatus(true, error.message, '检查地址和端口，以及服务器是否在运行。');
		return null;
	}
}

function setStatus(failed, title, detail) {
	const status = $('status');
	status.hidden = false;
	status.classList.toggle('error', failed);
	const strong = document.createElement('strong');
	strong.textContent = title;
	status.replaceChildren(strong);
	if (detail) status.append(span('', detail));
}

async function save(event) {
	event.preventDefault();
	const button = /** @type {HTMLButtonElement} */ ($('save'));
	const generation = ++navGeneration;
	button.disabled = true;
	// 连接检查期间可能返回列表、改去编辑另一台服务器。检查完以后表单已经不是这一台时放弃，
	// 免得把另一台的令牌和这一台的地址存在一起。
	const target = formServer;
	try {
		const result = await check(true);
		if (!result || formServer !== target || $('form').hidden || generation !== navGeneration) return;
		const token = field('token').value.trim() || null;
		if (result.info.require_token && !token) {
			setStatus(true, '这个服务器要求令牌', '在控制台的“设置 › 设备令牌”里新建一个，填到上面。');
			$('token').focus();
			return;
		}
		const name = field('name').value.trim() || result.info.name;
		if (normalizeUrl(field('url').value) !== result.origin) return;
		const server = {
			id: formServer?.id ?? newId(),
			name,
			url: result.origin,
			token,
			// 换了地址，上次的页面就不算了。
			lastUrl: formServer?.url === result.origin ? sanitizeLastUrl(formServer.lastUrl, result.origin) : null
		};
		servers = upsert(servers, server);
		await open(server, { generation });
	} finally {
		button.disabled = false;
	}
}

function remove() {
	const button = $('remove');
	// 原生的 confirm() 在 Android 的 WebView 里不一定有，改成再点一次。
	if (button.dataset.armed !== 'true') {
		button.dataset.armed = 'true';
		button.textContent = '再点一次删除';
		return;
	}
	delete button.dataset.armed;
	servers = servers.filter((server) => server.id !== formServer.id);
	if (current === formServer.id) current = null;
	persist();
	editing = servers.length > 0 && editing;
	if (servers.length === 0) {
		const hadFormHistory = Boolean(history.state?.shukuLauncherForm);
		showForm(null, { pushHistory: false });
		if (hadFormHistory && typeof history.back === 'function') {
			closingForm = true;
			history.back();
		} else if (hadFormHistory) {
			history.replaceState(null, '', location.pathname);
		}
	} else {
		leaveForm();
	}
}

function start() {
	// Clean up any persisted reader lastUrl left by older client versions.
	let sanitized = false;
	servers = servers.map((server) => {
		const clean = sanitizeLastUrl(server.lastUrl, server.url);
		if (clean !== (server.lastUrl ?? null)) {
			sanitized = true;
			return { ...server, lastUrl: clean };
		}
		return server;
	});
	if (sanitized) persist();

	const params = new URLSearchParams(location.search);
	const from = params.get('from');
	const serverHint = extractServerContext(from, params.get('server'));
	const offlineId = Number(params.get('offline'));
	const isOfflineHandoff = Number.isSafeInteger(offlineId) && offlineId > 0;
	if (window.shukuApp?.android && window.shukuApp.offline) setupOffline(params, serverHint);
	if (from) {
		if (isOfflineHandoff) {
			// Offline handoff returns to the originating page afterwards; keep lastUrl untouched.
			try {
				const origin = new URL(from).origin;
				const match = findServerByOrigin(servers, origin, serverHint ?? current, serverHint !== null);
				if (match && current !== match.id) {
					current = match.id;
					persist();
				}
			} catch {}
		} else {
			const remembered = rememberPage(servers, from, serverHint ?? current, serverHint !== null);
			servers = remembered.servers;
			current = remembered.current ?? current;
			persist();
		}
		history.replaceState(null, '', location.pathname);
	}
	const pendingReturn = consumePendingOfflineReturn();
	const last = servers.find((server) => server.id === current);
	const autoOpen = !from && !sessionStorage.getItem(STARTED_KEY) && last;
	sessionStorage.setItem(STARTED_KEY, '1');
	if (servers.length === 0) {
		showForm(null, { pushHistory: false });
	} else if (!from && pendingReturn) {
		// MainActivity was recreated while OfflineActivity was open; restore the originating
		// online page once if its server is reachable, without modifying saved lastUrl.
		showList();
		const generation = ++navGeneration;
		pendingOpen = pendingReturn.server;
		serverInfo(pendingReturn.server.url).then(
			() => {
				if (pendingOpen === pendingReturn.server && generation === navGeneration) {
					void open(pendingReturn.server, { resumeUrl: pendingReturn.url, generation });
				}
			},
			() => {}
		);
	} else if (autoOpen) {
		// 先确认服务器在线。不在线时停在列表上，不然窗口里只剩一张出错的页面，回不到这里。
		showList();
		const generation = ++navGeneration;
		pendingOpen = last;
		serverInfo(last.url).then(
			() => {
				if (pendingOpen === last && generation === navGeneration) {
					void open(last, { generation });
				}
			},
			() => {}
		);
	} else {
		showList();
	}
}

function setupOffline(params, serverHint = null) {
	const section = $('offline');
	const status = $('offline-status');
	const request = $('offline-request');
	const download = $('confirm-offline');
	section.hidden = false;
	function showError(cause) {
		status.textContent = cause instanceof Error ? cause.message : String(cause);
		status.hidden = false;
	}
	$('open-offline').addEventListener('click', () => {
		navGeneration++;
		pendingOpen = null;
		clearPendingOfflineReturn();
		request.hidden = true;
		window.__TAURI__.core.invoke('plugin:offline|open_library').catch(showError);
	});
	const archiveId = Number(params.get('offline'));
	if (!Number.isSafeInteger(archiveId) || archiveId <= 0) return;
	// 远端页面只带书号和返回地址，不接受它提供的服务器凭据或本机文件路径。
	const from = params.get('from');
	let origin;
	try {
		origin = new URL(from).origin;
	} catch {
		return;
	}
	const server = findServerByOrigin(servers, origin, serverHint ?? current, serverHint !== null);
	if (!server) {
		showError('请先在客户端保存这台服务器，再从书的详情页下载。');
		return;
	}
	const returnToOrigin = Boolean(from);
	$('offline-book').textContent = `${server.name} · ${params.get('title') || '#' + archiveId}`;
	request.hidden = false;
	document.body.prepend(section);
	download.focus();
	$('cancel-offline').addEventListener('click', () => {
		navGeneration++;
		clearPendingOfflineReturn();
		request.hidden = true;
		if (returnToOrigin && canHistoryBack()) history.back();
	});
	download.addEventListener('click', async () => {
		if (download.disabled) return;
		const generation = ++navGeneration;
		pendingOpen = null;
		download.disabled = true;
		status.hidden = true;
		try {
			const info = await serverInfo(origin, true);
			if (request.hidden || generation !== navGeneration) return;
			const currentServer = servers.find((entry) => entry.id === server.id && entry.url === origin);
			if (!currentServer) throw new Error('服务器已更改，请重新打开这本书。');
			if (info.require_token && !currentServer.token) throw new Error('请编辑这台服务器并保存设备令牌，再下载这本书。');
			if (returnToOrigin) savePendingOfflineReturn(currentServer.id, from, currentServer.url);
			await window.__TAURI__.core.invoke('plugin:offline|download_book', {
				serverId: currentServer.id, serverName: currentServer.name, origin,
				archiveId, token: currentServer.token
			});
			clearPendingOfflineReturn();
			request.hidden = true;
			if (generation === navGeneration && returnToOrigin && canHistoryBack()) history.back();
		} catch (cause) {
			clearPendingOfflineReturn();
			if (!request.hidden && generation === navGeneration) showError(cause);
		} finally {
			download.disabled = false;
		}
	});
}

$('toggle-edit').addEventListener('click', () => {
	navGeneration++;
	pendingOpen = null;
	editing = !editing;
	showList();
});
$('add').addEventListener('click', () => showForm(null));
$('back').addEventListener('click', leaveForm);
window.addEventListener?.('pageshow', (event) => {
	if (event?.persisted) {
		opening = false;
		pendingOpen = null;
		navGeneration++;
	}
});
window.addEventListener?.('popstate', () => {
	if (closingForm) {
		closingForm = false;
		if (!$('form').hidden && servers.length > 0 && !history.state?.shukuLauncherForm) {
			history.pushState?.({ shukuLauncherForm: true }, '');
		}
		return;
	}
	if (!$('form').hidden && !history.state?.shukuLauncherForm && servers.length > 0) {
		showList();
	}
});
$('url').addEventListener('input', () => {
	checkVersion++;
	checked = null;
	$('name').placeholder = '';
	$('status').hidden = true;
});
$('url').addEventListener('change', () => void check(true));
$('server-form').addEventListener('submit', save);
$('remove').addEventListener('click', remove);
void setupUpdates(() => {
	navGeneration++;
	pendingOpen = null;
});
start();
