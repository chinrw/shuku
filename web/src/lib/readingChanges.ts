import { ApiError, send, type Progress } from './api';
import { advanceLibraryRevision } from './libraryCache';

interface ReadingPatch {
	id: number;
	progress: Progress;
	filters_changed?: boolean;
}

interface ReadingChange {
	reading_revision: number;
	patch: ReadingPatch | null;
}

/** 每个可见书库页只挂一个请求。切回前台时从上次实际显示的版本补起。 */
export function watchReading(
	since: number,
	apply: (patch: ReadingPatch) => boolean,
	reload: () => Promise<void>
) {
	let current: AbortController | undefined;
	let retry: ReturnType<typeof setTimeout> | undefined;

	async function listen(signal: AbortSignal) {
		while (!signal.aborted) {
			try {
				const response = await send(fetch, `/api/reading/changes?since=${since}`, { signal, cache: 'no-store' });
				if (response.status === 204) continue;
				const { reading_revision, patch }: ReadingChange = await response.json();
				if (signal.aborted) return;
				if (!patch || !apply(patch)) {
					// 新列表挂载时会用它自己的版本重新订阅；先释放 current，避免 reload 未重新挂载时卡死。
					if (current?.signal === signal) current = undefined;
					await reload();
					return;
				}
				advanceLibraryRevision(since, reading_revision);
				since = reading_revision;
			} catch (error) {
				if (signal.aborted || (error instanceof ApiError && [401, 404].includes(error.status))) return;
				// 只有本机或私网可达时，浏览器也可能声称离线。先实际请求，网络失败后再参考它。
				if (error instanceof TypeError && !navigator.onLine) return pause();
				retry = setTimeout(() => listen(signal), 5000);
				return;
			}
		}
	}

	function pause() {
		clearTimeout(retry);
		current?.abort();
		current = undefined;
	}

	function sync() {
		if (document.hidden) return pause();
		if (current) return;
		current = new AbortController();
		void listen(current.signal);
	}

	function reconnect() {
		pause();
		sync();
	}

	document.addEventListener('visibilitychange', sync);
	window.addEventListener('offline', reconnect);
	window.addEventListener('online', reconnect);
	sync();
	return () => {
		pause();
		document.removeEventListener('visibilitychange', sync);
		window.removeEventListener('offline', reconnect);
		window.removeEventListener('online', reconnect);
	};
}
