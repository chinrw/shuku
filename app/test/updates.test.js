import assert from 'node:assert/strict';
import test from 'node:test';
import { formatUpdateProgress, setupUpdates } from '../ui/updates.js';
import { forall } from './prop.js';

class MockChannel {
	constructor(onmessage) {
		this.onmessage = onmessage ?? (() => {});
	}
	send(payload) {
		this.onmessage(payload);
	}
}

// 使用与自带页面相同的按钮和事件顺序，不需要启动 WebView 或下载真正的安装包。
function page(invoke, stored, { withChannel = true } = {}) {
	const elements = new Map();
	class Element {
		hidden = true;
		disabled = false;
		listeners = {};
		addEventListener(event, cb) { this.listeners[event] = cb; }
	}
	globalThis.document = {getElementById(id) {
		if (!elements.has(id)) elements.set(id, new Element());
		return elements.get(id);
	}};
	const core = withChannel ? { invoke, Channel: MockChannel } : { invoke };
	globalThis.window = { __TAURI__: { core } };
	globalThis.localStorage = {getItem: () => stored, setItem: (_, v) => { stored = v; }};
	return (id) => document.getElementById(id);
}

test('formatUpdateProgress 格式化各阶段文案与下载进度', () => {
	const mb = 1024 * 1024;
	assert.equal(formatUpdateProgress({ stage: 'checking_permission' }), '正在检查安装权限…');
	assert.equal(formatUpdateProgress({ stage: 'permission_prompt' }), '请在系统设置中允许 Shuku 安装应用…');
	assert.equal(
		formatUpdateProgress({ stage: 'downloading', downloaded: Math.round(12.4 * mb), total: Math.round(26.8 * mb) }),
		'正在下载更新… 12.4 / 26.8 MB (46%)'
	);
	assert.equal(
		formatUpdateProgress({ stage: 'downloading', downloaded: 5 * mb, total: null }),
		'正在下载更新… 5.0 MB'
	);
	assert.equal(formatUpdateProgress({ stage: 'downloading', downloaded: 0, total: null }), '正在下载更新…');
	assert.equal(formatUpdateProgress({ stage: 'verifying' }), '正在校验安装包…');
	assert.equal(formatUpdateProgress({ stage: 'installing' }), '正在准备安装更新…');
	assert.equal(formatUpdateProgress({ stage: 'waiting_foreground' }), '请返回 Shuku 以确认安装更新。');
	assert.equal(formatUpdateProgress({ stage: 'confirming' }), '请在系统弹窗中确认更新。');
	assert.equal(formatUpdateProgress({ stage: 'unknown' }), '');
});

test('后台只检查；只有显式确认才安装选中的渠道和版本并实时更新进度', async () => {
	const calls = [];
	const seen = [];
	const el = page(async (cmd, args) => {
		calls.push([cmd, args]);
		if (cmd === 'client_info') return { channel: 'nightly', version: '0.2.2', managed: false };
		if (cmd === 'check_client_update') return { status: 'available', version: '0.2.3+2004' };
		if (cmd === 'install_client_update') {
			assert.ok(args.onProgress instanceof MockChannel);
			args.onProgress.send({ stage: 'checking_permission' });
			seen.push(el('update-status').textContent);
			args.onProgress.send({ stage: 'downloading', downloaded: 13002342, total: 28101837 });
			seen.push(el('update-status').textContent);
			args.onProgress.send({ stage: 'verifying' });
			seen.push(el('update-status').textContent);
			args.onProgress.send({ stage: 'installing' });
			seen.push(el('update-status').textContent);
			args.onProgress.send({ stage: 'confirming' });
			seen.push(el('update-status').textContent);
			return { status: 'installed' };
		}
	});
	await setupUpdates(() => {});
	assert.equal(el('channel').value, 'nightly');
	assert.equal(el('installed-version').textContent, '0.2.2');
	assert.equal(el('update-status').textContent, '可更新到 0.2.3');
	assert.deepEqual(calls.map(([cmd]) => cmd), ['client_info', 'check_client_update']);
	assert.equal(el('install-update').hidden, false);

	await el('install-update').listeners.click();
	assert.equal(calls.at(-1)[0], 'install_client_update');
	assert.equal(calls.at(-1)[1].channel, 'nightly');
	assert.equal(calls.at(-1)[1].version, '0.2.3+2004');
	assert.deepEqual(seen, [
		'正在检查安装权限…',
		'正在下载更新… 12.4 / 26.8 MB (46%)',
		'正在校验安装包…',
		'正在准备安装更新…',
		'请在系统弹窗中确认更新。'
	]);
	assert.equal(el('update-status').textContent, '更新已安装。');
	assert.equal(el('install-update').hidden, true);
	assert.equal(el('install-update').disabled, false);
});

test('缺少安装权限、用户取消或下载失败后保留更新按钮以便一键重试', async () => {
	let attempt = 0;
	const el = page(async (cmd, args) => {
		if (cmd === 'client_info') return { channel: 'stable', version: '0.2.2', managed: false };
		if (cmd === 'check_client_update') return { status: 'available', version: '0.2.3+2004' };
		if (cmd === 'install_client_update') {
			attempt++;
			if (attempt === 1) {
				args.onProgress.send({ stage: 'permission_prompt' });
				assert.equal(el('update-status').textContent, '请在系统设置中允许 Shuku 安装应用…');
				return { status: 'permission_required' };
			}
			if (attempt === 2) {
				args.onProgress.send({ stage: 'downloading', downloaded: 1024 * 1024, total: 2 * 1024 * 1024 });
				throw '安装包 SHA-256 校验失败，请重试';
			}
			if (attempt === 3) {
				args.onProgress.send({ stage: 'confirming' });
				return { status: 'aborted' };
			}
			return { status: 'installed' };
		}
		assert.fail(cmd);
	});
	await setupUpdates(() => {});

	// 1. Permission required -> keeps button visible & re-enabled
	await el('install-update').listeners.click();
	assert.match(el('update-status').textContent, /未获得安装权限/);
	assert.equal(el('install-update').hidden, false);
	assert.equal(el('install-update').disabled, false);
	assert.equal(el('channel').disabled, false);
	assert.equal(el('check-update').disabled, false);

	// 2. Download/verify error -> keeps button visible & re-enabled
	await el('install-update').listeners.click();
	assert.equal(el('update-status').textContent, '没有安装更新：安装包 SHA-256 校验失败，请重试');
	assert.equal(el('install-update').hidden, false);
	assert.equal(el('install-update').disabled, false);

	// 3. System installer cancelled -> keeps button visible & re-enabled
	await el('install-update').listeners.click();
	assert.equal(el('update-status').textContent, '已取消安装更新。');
	assert.equal(el('install-update').hidden, false);
	assert.equal(el('install-update').disabled, false);

	// 4. Retry succeeds -> hides button
	await el('install-update').listeners.click();
	assert.equal(attempt, 4);
	assert.equal(el('update-status').textContent, '更新已安装。');
	assert.equal(el('install-update').hidden, true);
});

test('晚到的 onProgress 进度回调不能覆盖安装结束后的最终提示', async () => {
	const channels = [];
	let step = 0;
	const el = page(async (cmd, args) => {
		if (cmd === 'client_info') return { channel: 'nightly', version: '0.2.2', managed: false };
		if (cmd === 'check_client_update') return { status: 'available', version: '0.2.3+2004' };
		if (cmd === 'install_client_update') {
			channels.push(args.onProgress);
			step++;
			if (step === 1) throw '安装包 SHA-256 校验失败，请重试';
			if (step === 2) return { status: 'aborted' };
			if (step === 3) return { status: 'permission_required' };
			return { status: 'installed' };
		}
		assert.fail(cmd);
	});
	await setupUpdates(() => {});

	await el('install-update').listeners.click();
	channels[0].send({ stage: 'verifying' });
	channels[0].send({ stage: 'installing' });
	assert.equal(el('update-status').textContent, '没有安装更新：安装包 SHA-256 校验失败，请重试');
	assert.equal(el('install-update').hidden, false);

	await el('install-update').listeners.click();
	channels[1].send({ stage: 'confirming' });
	assert.equal(el('update-status').textContent, '已取消安装更新。');
	assert.equal(el('install-update').hidden, false);

	await el('install-update').listeners.click();
	channels[2].send({ stage: 'permission_prompt' });
	assert.match(el('update-status').textContent, /未获得安装权限/);
	assert.equal(el('install-update').hidden, false);

	await el('install-update').listeners.click();
	channels[3].send({ stage: 'downloading', downloaded: 1024, total: 2048 });
	assert.equal(el('update-status').textContent, '更新已安装。');
	assert.equal(el('install-update').hidden, true);
});

test('桌面端无 Channel 回退与错误重试仍正常工作', async () => {
	const calls = [];
	const el = page(async (cmd, args) => {
		calls.push([cmd, args]);
		if (cmd === 'client_info') return { channel: 'stable', version: '0.2.2', managed: false };
		if (cmd === 'check_client_update') return { status: 'available', version: '0.2.3+2004' };
		if (cmd === 'install_client_update') {
			if (calls.filter(([c]) => c === 'install_client_update').length === 1) {
				throw new Error('network timeout');
			}
			return { status: 'installed' };
		}
	}, null, { withChannel: false });
	await setupUpdates(() => {});

	await el('install-update').listeners.click();
	assert.deepEqual(calls.at(-1), ['install_client_update', { channel: 'stable', version: '0.2.3+2004' }]);
	assert.equal(el('update-status').textContent, '没有安装更新：network timeout');
	assert.equal(el('install-update').hidden, false);

	await el('install-update').listeners.click();
	assert.equal(el('install-update').hidden, true);
});

test('选择较旧的稳定渠道或缺少清单时不提供安装', async () => {
	for (const result of ['current','unavailable']) {
		const el = page(async (cmd) => {
			if (cmd === 'client_info') return { channel:'nightly', version:'0.1.4+1005', managed:false };
			if (cmd === 'check_client_update') return {status:result};
			assert.fail(cmd);
		},'stable');
		await setupUpdates(() => {});
		assert.equal(el('channel').value,'stable');
		assert.equal(el('install-update').hidden,true);
	}
});

test('包管理器安装既不向更新服务发请求，也不提供下载', async () => {
	const el = page(async (cmd) => {
		if (cmd === 'check_client_update') return {status:'managed'};
		assert.equal(cmd,'client_info');
		return {channel:'stable',version:'0.1.3',managed:true};
	});
	await setupUpdates(() => {});
	assert.equal(el('check-update').disabled,true);
	assert.equal(el('install-update').hidden,true);
});

test('换渠道后晚到的 Nightly 结果不能覆盖 Stable', async () => {
	let finishNightly;
	const el = page(async (cmd, args) => {
		if (cmd === 'client_info') return {channel:'nightly',version:'0.1.3',managed:false};
		if (cmd === 'check_client_update' && args.channel === 'stable') return {status:'current'};
		if (cmd === 'check_client_update') return new Promise((resolve) => { finishNightly = resolve; });
		assert.fail(cmd);
	});
	const started = setupUpdates(() => {});
	await new Promise((resolve) => setImmediate(resolve));
	el('channel').value = 'stable';
	el('channel').listeners.change();
	await new Promise((resolve) => setImmediate(resolve));
	finishNightly({status:'available',version:'0.1.4+1005'});
	await started;
	assert.equal(el('install-update').hidden,true);
	assert.match(el('update-status').textContent,/没有可用的新版本/);
});

test('属性 UPD：乱序渠道切换与检查响应始终以最后一次请求为准', async () => {
	await forall('updates-race', (rng) => {
		const initialChannel = rng.pick(['stable', 'nightly']);
		const switches = rng.array(1, 5, () => rng.pick(['stable', 'nightly']));
		const outcomes = Array.from({ length: switches.length + 1 }, (_, i) => ({
			kind: rng.pick(['available', 'current', 'unavailable', 'error']),
			version: `0.${rng.int(1, 3)}.${i + 1}+${rng.int(1000, 9999)}`
		}));
		const resolveOrder = outcomes.map((_, idx) => idx);
		for (let i = resolveOrder.length - 1; i > 0; i--) {
			const j = rng.int(0, i);
			[resolveOrder[i], resolveOrder[j]] = [resolveOrder[j], resolveOrder[i]];
		}
		return { initialChannel, switches, outcomes, resolveOrder };
	}, async ({ initialChannel, switches, outcomes, resolveOrder }) => {
		const pending = [];
		const el = page(async (cmd) => {
			if (cmd === 'client_info') return { channel: initialChannel, version: '0.1.0', managed: false };
			if (cmd === 'check_client_update') return new Promise((resolve, reject) => pending.push({ resolve, reject }));
			assert.fail(cmd);
		});
		const started = setupUpdates(() => {});
		await new Promise((resolve) => setImmediate(resolve));
		for (const nextChannel of switches) {
			el('channel').value = nextChannel;
			el('channel').listeners.change();
			await new Promise((resolve) => setImmediate(resolve));
		}
		assert.equal(pending.length, outcomes.length);
		for (const idx of resolveOrder) {
			const o = outcomes[idx];
			if (o.kind === 'error') pending[idx].reject(new Error('network down'));
			else if (o.kind === 'available') pending[idx].resolve({ status: 'available', version: o.version });
			else pending[idx].resolve({ status: o.kind });
			await new Promise((resolve) => setImmediate(resolve));
		}
		await started;
		const last = outcomes.at(-1);
		if (last.kind === 'available') {
			assert.equal(el('install-update').hidden, false);
			assert.equal(el('update-status').textContent, `可更新到 ${last.version.split('+')[0]}`);
		} else {
			assert.equal(el('install-update').hidden, true);
			if (last.kind === 'current') assert.match(el('update-status').textContent, /没有可用的新版本/);
			else if (last.kind === 'unavailable') assert.match(el('update-status').textContent, /尚无适用的客户端更新包/);
			else assert.match(el('update-status').textContent, /检查失败：/);
		}
	}, { runs: 40 });
});

test('静默启动检查进行中时不禁用检查更新按钮，同渠道点击立即升级为手动检查并复用请求', async () => {
	const cases = [
		{
			name: 'current',
			settle: (resolve) => resolve({ status: 'current' }),
			expectedStatus: '没有可用的新版本。',
			expectedInstallHidden: true
		},
		{
			name: 'unavailable',
			settle: (resolve) => resolve({ status: 'unavailable' }),
			expectedStatus: '此渠道尚无适用的客户端更新包。',
			expectedInstallHidden: true
		},
		{
			name: 'available',
			settle: (resolve) => resolve({ status: 'available', version: '0.2.5+2006' }),
			expectedStatus: '可更新到 0.2.5',
			expectedInstallHidden: false
		},
		{
			name: 'error',
			settle: (_resolve, reject) => reject(new Error('GitHub request timed out')),
			expectedStatus: '检查失败：GitHub request timed out',
			expectedInstallHidden: true
		}
	];

	for (const c of cases) {
		let checkCalls = 0;
		let resolveStartup;
		let rejectStartup;
		const el = page(async (cmd) => {
			if (cmd === 'client_info') return { channel: 'nightly', version: '0.2.4', managed: false };
			if (cmd === 'check_client_update') {
				checkCalls++;
				return new Promise((resolve, reject) => {
					resolveStartup = resolve;
					rejectStartup = reject;
				});
			}
			assert.fail(cmd);
		});

		const started = setupUpdates(() => {});
		await new Promise((resolve) => setImmediate(resolve));

		// Silent startup check is in flight: button remains enabled and status remains hidden.
		assert.equal(checkCalls, 1, c.name);
		assert.equal(el('check-update').disabled, false, c.name);
		assert.equal(el('update-status').hidden, true, c.name);
		assert.equal(el('update-status').textContent, '', c.name);

		// Clicking check-update on the same channel promotes the in-flight request without a second IPC call.
		const manualDone = el('check-update').listeners.click();
		assert.equal(checkCalls, 1, c.name);
		assert.equal(el('check-update').disabled, true, c.name);
		assert.equal(el('update-status').hidden, false, c.name);
		assert.equal(el('update-status').textContent, '正在检查…', c.name);

		c.settle(resolveStartup, rejectStartup);
		await Promise.all([started, manualDone]);

		assert.equal(checkCalls, 1, c.name);
		assert.equal(el('check-update').disabled, false, c.name);
		assert.equal(el('update-status').hidden, false, c.name);
		assert.equal(el('update-status').textContent, c.expectedStatus, c.name);
		assert.equal(el('install-update').hidden, c.expectedInstallHidden, c.name);
	}
});

test('静默启动检查失败且未手动点击时保持静默无未处理异常，后续点击发起全新检查', async () => {
	const unhandled = [];
	const onUnhandled = (reason) => unhandled.push(reason);
	process.on('unhandledRejection', onUnhandled);
	try {
		const checkArgs = [];
		let rejectStartup;
		const el = page(async (cmd, args) => {
			if (cmd === 'client_info') return { channel: 'stable', version: '0.2.4', managed: false };
			if (cmd === 'check_client_update') {
				checkArgs.push(args);
				if (checkArgs.length === 1) {
					return new Promise((_resolve, reject) => { rejectStartup = reject; });
				}
				return { status: 'current' };
			}
			assert.fail(cmd);
		});

		const started = setupUpdates(() => {});
		await new Promise((resolve) => setImmediate(resolve));
		assert.equal(el('check-update').disabled, false);

		rejectStartup(new Error('offline'));
		await started;
		await new Promise((resolve) => setImmediate(resolve));

		assert.deepEqual(unhandled, []);
		assert.equal(el('check-update').disabled, false);
		assert.equal(el('update-status').textContent, '');
		assert.equal(el('update-status').hidden, true);
		assert.equal(el('install-update').hidden, true);

		// A subsequent manual click starts a fresh check on the current channel.
		await el('check-update').listeners.click();
		assert.deepEqual(checkArgs, [{ channel: null }, { channel: 'stable' }]);
		assert.equal(el('check-update').disabled, false);
		assert.equal(el('update-status').textContent, '没有可用的新版本。');
		assert.equal(el('update-status').hidden, false);
	} finally {
		process.off('unhandledRejection', onUnhandled);
	}
});

test('静默启动检查未完成时切换渠道会发起新渠道检查并忽略过期启动结果', async () => {
	const checkArgs = [];
	let resolveStartup;
	let resolveStable;
	const el = page(async (cmd, args) => {
		if (cmd === 'client_info') return { channel: 'nightly', version: '0.2.4', managed: false };
		if (cmd === 'check_client_update') {
			checkArgs.push(args);
			if (checkArgs.length === 1) {
				return new Promise((resolve) => { resolveStartup = resolve; });
			}
			return new Promise((resolve) => { resolveStable = resolve; });
		}
		assert.fail(cmd);
	});

	const started = setupUpdates(() => {});
	await new Promise((resolve) => setImmediate(resolve));
	assert.equal(el('check-update').disabled, false);

	// Switch channel while startup check is still pending.
	el('channel').value = 'stable';
	el('channel').listeners.change();
	assert.deepEqual(checkArgs, [{ channel: null }, { channel: 'stable' }]);
	assert.equal(el('check-update').disabled, true);
	assert.equal(el('update-status').textContent, '正在检查…');

	// Stale startup check settles first: must not overwrite status or re-enable check button early.
	resolveStartup({ status: 'available', version: '0.2.5+2006' });
	await started;
	assert.equal(el('check-update').disabled, true);
	assert.equal(el('update-status').textContent, '正在检查…');
	assert.equal(el('install-update').hidden, true);

	// New channel check settles.
	resolveStable({ status: 'unavailable' });
	await new Promise((resolve) => setImmediate(resolve));
	assert.equal(el('check-update').disabled, false);
	assert.equal(el('update-status').textContent, '此渠道尚无适用的客户端更新包。');
	assert.equal(el('install-update').hidden, true);
});

test('静默启动检查已完成后再点击检查更新会发起全新请求', async () => {
	const checkArgs = [];
	const el = page(async (cmd, args) => {
		if (cmd === 'client_info') return { channel: 'stable', version: '0.2.4', managed: false };
		if (cmd === 'check_client_update') {
			checkArgs.push(args);
			if (checkArgs.length === 1) return { status: 'current' };
			return { status: 'available', version: '0.2.5+2006' };
		}
		assert.fail(cmd);
	});

	await setupUpdates(() => {});
	assert.equal(checkArgs.length, 1);
	assert.equal(el('check-update').disabled, false);
	assert.equal(el('update-status').hidden, true);

	await el('check-update').listeners.click();
	assert.deepEqual(checkArgs, [{ channel: null }, { channel: 'stable' }]);
	assert.equal(el('check-update').disabled, false);
	assert.equal(el('update-status').textContent, '可更新到 0.2.5');
	assert.equal(el('install-update').hidden, false);
});

test('已保存渠道偏好时静默启动检查可同渠道升级，且升级后换渠道仍能忽略过期启动结果', async () => {
	const checkArgs = [];
	let rejectStartup;
	let resolveNightly;
	const el = page(async (cmd, args) => {
		if (cmd === 'client_info') return { channel: 'nightly', version: '0.2.4', managed: false };
		if (cmd === 'check_client_update') {
			checkArgs.push(args);
			if (checkArgs.length === 1) {
				return new Promise((_resolve, reject) => { rejectStartup = reject; });
			}
			return new Promise((resolve) => { resolveNightly = resolve; });
		}
		assert.fail(cmd);
	}, 'stable');

	const started = setupUpdates(() => {});
	await new Promise((resolve) => setImmediate(resolve));
	assert.equal(el('channel').value, 'stable');
	assert.equal(el('check-update').disabled, false);

	// Same stored channel ('stable') promotes in-flight startup check without duplicate IPC.
	const promoted = el('check-update').listeners.click();
	assert.deepEqual(checkArgs, [{ channel: 'stable' }]);
	assert.equal(el('check-update').disabled, true);
	assert.equal(el('update-status').textContent, '正在检查…');

	// Switching channel supersedes the promoted startup check.
	el('channel').value = 'nightly';
	el('channel').listeners.change();
	assert.deepEqual(checkArgs, [{ channel: 'stable' }, { channel: 'nightly' }]);
	assert.equal(el('check-update').disabled, true);

	// Stale promoted startup error must not overwrite status or re-enable check button.
	rejectStartup(new Error('stale timeout'));
	await Promise.all([started, promoted]);
	assert.equal(el('check-update').disabled, true);
	assert.equal(el('update-status').textContent, '正在检查…');

	resolveNightly({ status: 'current' });
	await new Promise((resolve) => setImmediate(resolve));
	assert.equal(el('check-update').disabled, false);
	assert.equal(el('update-status').textContent, '没有可用的新版本。');
});

test('版本已变化错误会收起过期的安装按钮，避免重复点击旧版本', async () => {
	const el = page(async (cmd) => {
		if (cmd === 'client_info') return { channel: 'nightly', version: '0.2.6', managed: false };
		if (cmd === 'check_client_update') return { status: 'available', version: '0.2.7+2008' };
		if (cmd === 'install_client_update') throw '版本已变化，请重新检查更新';
		assert.fail(cmd);
	});
	await setupUpdates(() => {});
	assert.equal(el('install-update').hidden, false);

	await el('install-update').listeners.click();
	assert.equal(el('update-status').textContent, '没有安装更新：版本已变化，请重新检查更新');
	assert.equal(el('install-update').hidden, true);
	assert.equal(el('check-update').disabled, false);
});
