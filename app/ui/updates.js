// 渠道偏好只在自带页面的源里保存，远端书库没有更新权限。
const CHANNEL_KEY = 'shuku.updateChannel';
const MEGABYTE = 1024 * 1024;

function formatMegabytes(bytes) {
	return (bytes / MEGABYTE).toFixed(1);
}

export function formatUpdateProgress(progress) {
	if (!progress || typeof progress !== 'object') return '';
	switch (progress.stage) {
		case 'checking_permission':
			return '正在检查安装权限…';
		case 'permission_prompt':
			return '请在系统设置中允许 Shuku 安装应用…';
		case 'downloading': {
			const downloaded = typeof progress.downloaded === 'number' && Number.isFinite(progress.downloaded)
				? Math.max(0, progress.downloaded)
				: 0;
			const total = typeof progress.total === 'number' && Number.isFinite(progress.total) && progress.total > 0
				? progress.total
				: null;
			if (total !== null) {
				const shown = Math.min(downloaded, total);
				const percent = Math.min(100, Math.round((shown / total) * 100));
				return `正在下载更新… ${formatMegabytes(shown)} / ${formatMegabytes(total)} MB (${percent}%)`;
			}
			if (downloaded > 0) {
				return `正在下载更新… ${formatMegabytes(downloaded)} MB`;
			}
			return '正在下载更新…';
		}
		case 'verifying':
			return '正在校验安装包…';
		case 'installing':
			return '正在准备安装更新…';
		case 'waiting_foreground':
			return '请返回 Shuku 以确认安装更新。';
		case 'confirming':
			return '请在系统弹窗中确认更新。';
		default:
			return '';
	}
}

export async function setupUpdates(stayOnList) {
	const invoke = window.__TAURI__?.core?.invoke;
	if (!invoke) return;
	const section = document.getElementById('updates');
	const channel = document.getElementById('channel');
	const checkButton = document.getElementById('check-update');
	const install = document.getElementById('install-update');
	const status = document.getElementById('update-status');
	const stored = localStorage.getItem(CHANNEL_KEY);
	const preference = ['stable', 'nightly'].includes(stored) ? stored : null;
	// 与自动打开上次服务器并行。即使列表马上导航走，原生检查也已经启动。
	const details = invoke('client_info');
	const startup = invoke('check_client_update', { channel: preference });
	// Catch startup rejection immediately so silent background checks never produce unhandled rejections,
	// while keeping the original error intact if the user promotes it to a manual check.
	let startupSettled = false;
	const initial = startup.then(
		(value) => {
			startupSettled = true;
			return { ok: true, value };
		},
		(error) => {
			startupSettled = true;
			return { ok: false, error };
		}
	);
	const info = await details;
	const initialChannel = preference ?? info.channel;
	channel.value = initialChannel;
	document.getElementById('installed-version').textContent = info.version;
	section.hidden = false;
	let request = 0;
	let offered = null;
	let silentStartup = null;

	function message(text) {
		status.textContent = text;
		status.hidden = !text;
	}

	function check(manual, pending) {
		const token = ++request;
		const state = { manual };
		silentStartup = null;
		offered = null;
		install.hidden = true;
		if (state.manual) {
			checkButton.disabled = true;
			message('正在检查…');
		} else {
			message('');
		}
		const run = (async () => {
			try {
				let result;
				if (pending) {
					const settled = await pending;
					if (!settled.ok) throw settled.error;
					result = settled.value;
				} else {
					result = await invoke('check_client_update', { channel: channel.value });
				}
				if (token !== request || !result) return;
				if (result.status === 'available') {
					offered = result.version;
					message('可更新到 ' + offered.split('+')[0]);
					install.hidden = false;
				} else if (state.manual) {
					message(result.status === 'unavailable' ? '此渠道尚无适用的客户端更新包。' : '没有可用的新版本。');
				}
			} catch (error) {
				if (token === request && state.manual) {
					message('检查失败：' + (error instanceof Error ? error.message : String(error)));
				}
			} finally {
				if (silentStartup?.token === token) silentStartup = null;
				if (token === request && state.manual) checkButton.disabled = false;
			}
		})();
		if (!manual && pending && !startupSettled) {
			silentStartup = { token, channel: initialChannel, state, done: run };
		}
		return run;
	}

	section.addEventListener('pointerdown', stayOnList);
	section.addEventListener('focusin', stayOnList);
	if (info.managed) {
		checkButton.disabled = true;
		message('此安装方式不在应用内更新，请通过包管理器或原安装方式升级。');
	}
	channel.addEventListener('change', () => {
		localStorage.setItem(CHANNEL_KEY, channel.value);
		if (!info.managed) void check(true);
	});
	checkButton.addEventListener('click', () => {
		if (info.managed || checkButton.disabled) return;
		if (
			silentStartup &&
			!startupSettled &&
			request === silentStartup.token &&
			channel.value === silentStartup.channel
		) {
			const promoted = silentStartup;
			silentStartup = null;
			promoted.state.manual = true;
			checkButton.disabled = true;
			message('正在检查…');
			return promoted.done;
		}
		return check(true);
	});
	install.addEventListener('click', async () => {
		if (!offered || install.disabled) return;
		const version = offered;
		request++;
		silentStartup = null;
		channel.disabled = checkButton.disabled = install.disabled = true;
		let active = true;
		let completed = false;
		let onProgress = null;
		try {
			message('正在准备更新…');
			const args = { channel: channel.value, version };
			const Channel = window.__TAURI__?.core?.Channel;
			if (typeof Channel === 'function') {
				onProgress = new Channel();
				onProgress.onmessage = (progress) => {
					if (!active) return;
					const text = formatUpdateProgress(progress);
					if (text) message(text);
				};
				args.onProgress = onProgress;
			}
			const outcome = await invoke('install_client_update', args);
			if (outcome?.status === 'permission_required') {
				message('未获得安装权限，请允许 Shuku 安装应用后重试。');
			} else if (outcome?.status === 'aborted') {
				message('已取消安装更新。');
			} else {
				completed = true;
				message('更新已安装。');
			}
		} catch (error) {
			const detail = error instanceof Error ? error.message : String(error);
			if (detail.includes('版本已变化')) {
				completed = true;
			}
			message('没有安装更新：' + detail);
		} finally {
			active = false;
			if (onProgress) onProgress.onmessage = () => {};
			if (completed) {
				install.hidden = true;
				offered = null;
			}
			channel.disabled = checkButton.disabled = install.disabled = false;
		}
	});
	if (!info.managed) await check(false, initial);
}
