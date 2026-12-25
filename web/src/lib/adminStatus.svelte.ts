import { status, type Status } from './admin';

/** 控制台打开时每隔这么久刷新一次状态。 */
const INTERVAL = 5000;

/**
 * 控制台各页共用的状态。布局挂载时开始轮询，离开控制台后停止；
 * 操作完成后调用 refresh 立即更新，不等下一轮。
 */
class AdminStatus {
	current = $state<Status | null>(null);
	error = $state<string | null>(null);
	/** 最近一次成功取到状态的时间，Unix 毫秒。 */
	updated = $state(0);
	#timer: ReturnType<typeof setInterval> | undefined;
	#onVisibility: (() => void) | undefined;
	#seq = 0;
	#inFlight = false;

	async refresh(force = true) {
		if (!force && (this.#inFlight || (typeof document !== 'undefined' && document.hidden))) return;
		const seq = ++this.#seq;
		this.#inFlight = true;
		try {
			const next = await status();
			if (seq !== this.#seq) return;
			this.current = next;
			this.error = null;
			this.updated = Date.now();
		} catch (error) {
			if (seq !== this.#seq) return;
			this.error = error instanceof Error ? error.message : String(error);
		} finally {
			if (seq === this.#seq) this.#inFlight = false;
		}
	}

	#stopPolling() {
		clearInterval(this.#timer);
		this.#timer = undefined;
		if (this.#onVisibility && typeof document !== 'undefined') {
			document.removeEventListener('visibilitychange', this.#onVisibility);
		}
		this.#onVisibility = undefined;
	}

	/** 返回停止轮询的函数，给 $effect 当清理函数用。 */
	poll(): () => void {
		this.#stopPolling();
		void this.refresh(true);
		const timer = setInterval(() => void this.refresh(false), INTERVAL);
		this.#timer = timer;
		const onVisibility = () => {
			if (typeof document !== 'undefined' && !document.hidden) void this.refresh(true);
		};
		this.#onVisibility = onVisibility;
		if (typeof document !== 'undefined') {
			document.addEventListener('visibilitychange', onVisibility);
		}
		return () => {
			if (this.#timer === timer) this.#stopPolling();
		};
	}
}

export const adminStatus = new AdminStatus();
