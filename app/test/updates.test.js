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
