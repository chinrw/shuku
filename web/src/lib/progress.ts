import { putProgress, type Progress, type ProgressReport } from './api';

type Send = (
	id: number,
	progress: ProgressReport,
	options: { keepalive: boolean }
) => Promise<{ accepted: boolean; progress: Progress }>;

// 从书库立刻重新点进同一本时，上个阅读器的 PUT 可能还在合批。只用于定位，不当成写入回执。
const inFlight = new Map<number, ProgressReport>();

export function resumePage(id: number, saved: Progress | null): number {
	const pending = inFlight.get(id);
	if (pending && (!saved || pending.client_time > saved.client_time)) return pending.page;
	return saved?.page ?? 0;
}

/**
 * 翻页时记下页码和翻页时刻，停顿一段时间后只上报最后一页。
 * 服务端按 client_time 判断新旧，所以时刻取翻页的那一刻，不取发送的时刻。
 */
export class ProgressReporter {
	#pending: ProgressReport | null = null;
	#lastPageTime: number | undefined;
	/** 单调钳制后的最近翻页时刻，防止系统时钟回拨导致 last_page_time > client_time 被服务端 400 拒绝。 */
	#lastTime = -Infinity;
	#sending = new Set<Promise<void>>();
	#timer: ReturnType<typeof setTimeout> | undefined;

	constructor(
		private readonly id: number,
		private readonly lastPage: number,
		/** 定时发送失败时调用；直接调用 flush 时错误由调用方处理。 */
		private readonly onError: (error: unknown) => void,
		private readonly send: Send = putProgress,
		private readonly delay = 1000
	) {}

	turn(page: number, now = Date.now()) {
		const time = Math.max(now, this.#lastTime + 1);
		this.#lastTime = time;
		this.#pending = { page, client_time: time };
		if (page === this.lastPage) this.#lastPageTime = time;
		clearTimeout(this.#timer);
		this.#timer = setTimeout(() => this.flush().catch(this.onError), this.delay);
	}

	/** 离开阅读页时用 keepalive 立即发送，页面卸载后请求仍会完成。 */
	async flush(keepalive = false) {
		clearTimeout(this.#timer);
		const progress = this.#pending;
		if (progress === null) return;
		this.#pending = null;
		const visit = this.#lastPageTime;
		if (visit !== undefined && progress.page !== this.lastPage) progress.last_page_time = visit;
		const sending = this.send(this.id, progress, { keepalive }).then((result) => {
			// 只有服务端明确接受（accepted）本次上报才清除待补报末页；旧回复不能清掉新记下的末页。
			if (result?.accepted && this.#lastPageTime === visit) this.#lastPageTime = undefined;
		});
		this.#sending.add(sending);
		inFlight.set(this.id, progress);
		try {
			await sending;
		} finally {
			this.#sending.delete(sending);
			if (inFlight.get(this.id) === progress) inFlight.delete(this.id);
		}
	}

	/** 同一阅读器里手动改读完标记时，先等之前的翻页落库；成功后不再重报之前的末页。 */
	async mark<T>(change: () => Promise<T>): Promise<T> {
		const visit = this.#lastPageTime;
		await Promise.all([...this.#sending, this.flush()]);
		const result = await change();
		if (this.#lastPageTime === visit) this.#lastPageTime = undefined;
		return result;
	}
}
