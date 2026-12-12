import { SvelteMap } from 'svelte/reactivity';
import { setFinished, type Progress } from './api';

// 写入确认时可能已有旧列表在途。单本写入返回完整进度，批量接口只确认读完标记。
const SNAPSHOT_LAG = 11_000;
type Change = { value: Progress | null | boolean; at: number; firstMark?: number };
const overrides = new SvelteMap<number, Change>();
const queues = new Map<number, Promise<unknown>>();
// 每本书至多一个标记请求在途。期间收到翻页或批量写入的结果，就撤销该请求回填的资格。
const awaitingMark = new Set<number>();

/** 角标、进度条和续读入口读取同一份进度。批量标读完时，有进度的书仍停在原页。 */
export function effectiveProgress(id: number, loaded: Progress | null, pageCount: number): Progress | null {
	if (pageCount === 0) return null;
	const change = overrides.get(id);
	if (!change) return loaded;
	const { value, firstMark } = change;
	if (typeof value !== 'boolean') {
		// 重扫缩页时，即使旧回执的时间戳更大，也不能重新显示不存在的页。
		if (!value || value.page >= pageCount) return loaded;
		return loaded && loaded.client_time > value.client_time ? loaded : value;
	}
	if (loaded) return loaded.finished === value ? loaded : { ...loaded, finished: value };
	// 首次批量标读完会生成末页进度，再取消仍保留该页。仅在显示期间用确认时间排序。
	return firstMark === undefined ? null : { page: pageCount - 1, client_time: firstMark, finished: value };
}

export function rememberProgress(id: number, progress: Progress | null) {
	awaitingMark.delete(id);
	overrides.set(id, { value: progress, at: Date.now() });
}

/** 记下一批书已经写进服务端的新标记。 */
export function noteFinished(ids: number[], finished: boolean) {
	const at = Date.now();
	for (const id of ids) {
		awaitingMark.delete(id);
		const change = overrides.get(id);
		const previous = change?.value;
		const value = previous && typeof previous !== 'boolean' ? { ...previous, finished } : finished;
		overrides.set(id, { value, at, firstMark: change?.firstMark ?? (finished ? at : undefined) });
	}
}

/** 换上了 `now` 时从搜索快照取的列表：快照已经包含的改动不用再记着。 */
export function settleFinished(now: number, synchronized = false) {
	for (const [id, { at }] of overrides) {
		if (synchronized ? now >= at : now - at >= SNAPSHOT_LAG) overrides.delete(id);
	}
}

/** 按条件批量改了标记，不知道是哪几本：全部丢掉，等快照刷新。 */
export function forgetFinished() {
	overrides.clear();
	awaitingMark.clear();
}

/** 标记读完或取消：同一本书的请求串行发出，不同书互不阻塞。 */
export function markFinished(id: number, finished: boolean): Promise<Progress | null> {
	const previous = queues.get(id);
	const run = async (): Promise<Progress | null> => {
		awaitingMark.add(id);
		try {
			const progress = await setFinished(id, finished);
			if (awaitingMark.has(id)) rememberProgress(id, progress);
			return progress;
		} finally {
			awaitingMark.delete(id);
		}
	};
	const task = previous ? previous.then(run, run) : run();
	queues.set(id, task);
	return task.finally(() => {
		if (queues.get(id) === task) queues.delete(id);
	});
}
