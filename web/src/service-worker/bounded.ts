// 有容量上限的 Cache Storage。一张原图最大能到 25 MB，不限的话读几本书就能占掉几个 GB。

/** 删到上限的这个比例以下再停，免得每存一张就删一张。 */
const TRIM_TARGET = 0.9;
/** 单个响应超过上限的这个比例就不存，免得一张大图把其他缓存全挤掉。 */
const MAX_ENTRY = 0.25;

/**
 * 按存入的先后淘汰：Cache Storage 的 `keys()` 按存入顺序返回，`put` 同一个地址会移到最后。
 * 命中缓存时不调整顺序（那要把整张图再写一遍），所以是先进先出，近似“最近读的书留着”。
 */
export class BoundedCache {
	/** 内存索引（按写入先后排序），避免每次淘汰全量扫描 Cache Storage。 */
	#sizes: Map<string, number> | null = null;
	#total = 0;
	#queue: Promise<void> = Promise.resolve();
	/** 有清空操作排队或进行中时，`match` 必须等它结束，防止命中清理前的旧缓存。 */
	#clearing: Promise<void> | null = null;

	constructor(
		private readonly name: string,
		/** 上限可能要问 `navigator.storage.estimate()`，所以是异步的。 */
		private readonly budget: () => Promise<number>,
		private readonly storage: Pick<CacheStorage, 'open' | 'delete'> = caches
	) {}

	async match(url: string): Promise<Response | undefined> {
		while (this.#clearing) await this.#clearing;
		return (await this.storage.open(this.name)).match(url);
	}

	/** 刚确认写入或删除就断网时，先等之前排队的本地改动完成。 */
	async matchAfterWrites(url: string) {
		await this.#queue;
		return this.match(url);
	}

	/**
	 * 存入一个响应。超过上限时从最早存入的开始删。轮到写入时 `current()` 为假就不写，
	 * 用来丢掉退出登录之前发出、之后才返回的请求。
	 */
	put(url: string, response: Response, current: () => boolean = () => true): Promise<void> {
		return this.#enqueue(() => (current() ? this.#write(url, response) : undefined));
	}

	/** 在同一写队列里读、改、写，较早的进度回复不能盖掉新位置。 */
	update(url: string, current: () => boolean, change: (cached?: Response) => Promise<Response | undefined>) {
		return this.#enqueue(async () => {
			if (!current()) return;
			const response = await change(await (await this.storage.open(this.name)).match(url));
			if (response) await this.#write(url, response);
		});
	}

	remove(url: string, current: () => boolean) {
		return this.#enqueue(() => (current() ? this.#removeNow(url) : undefined));
	}

	async #write(url: string, response: Response) {
		const budget = await this.budget();
		const rawLength = response.headers.get('content-length');
		let size = rawLength === null || rawLength.trim() === '' ? NaN : Number(rawLength);
		if (!Number.isFinite(size) || size <= 0) {
			// 服务端的图片和 JSON 都带 Content-Length，没有时才读完整个响应来数。
			const body = await response.blob();
			size = body.size;
			const headers = new Headers(response.headers);
			headers.set('content-length', String(size));
			// blob() 已经解压正文，去掉原 Content-Encoding 避免头与正文长度语义矛盾。
			headers.delete('content-encoding');
			response = new Response(body, {
				status: response.status,
				statusText: response.statusText,
				headers
			});
		}
		if (budget <= 0 || size > budget * MAX_ENTRY) {
			// 响应涨过单条上限时清掉同地址旧缓存，免得离线回退返回过期数据。
			await this.#removeNow(url);
			return;
		}
		// 存入、计数和删除整个排队：并发替换同一个地址时，各自读到的旧大小才不会重复扣减。
		// 阅读器一次最多预取两张图，除了动图，同时取两张时都是一两 MB 的缩小的图，排队不会
		// 让多少响应积在内存里。
		await this.#store(url, response, size, budget);
	}

	/** 删掉整个缓存。排在已经开始的写入后面，所以删完以后不会再有旧的写入。 */
	clear(): Promise<void> {
		const step = this.#enqueue(async () => {
			await this.storage.delete(this.name);
			this.#sizes = new Map();
			this.#total = 0;
		});
		const done = step.catch(() => {});
		this.#clearing = done;
		void done.finally(() => {
			if (this.#clearing === done) this.#clearing = null;
		});
		return step;
	}

	#enqueue(task: () => Promise<void> | undefined): Promise<void> {
		const step = this.#queue.then(task);
		this.#queue = step.catch(() => {});
		return step;
	}

	async #index(cache: Cache): Promise<Map<string, number>> {
		if (this.#sizes !== null) return this.#sizes;
		const keys = await cache.keys();
		const sizes = await Promise.all(keys.map(async (key) => [key.url, await entrySize(cache, key)] as const));
		const map = new Map<string, number>();
		let total = 0;
		for (const [key, size] of sizes) {
			map.set(key, size);
			total += size;
		}
		this.#sizes = map;
		this.#total = total;
		return map;
	}

	async #deleteEntry(cache: Cache, sizes: Map<string, number>, url: string) {
		await cache.delete(url);
		const prev = sizes.get(url);
		if (prev !== undefined) {
			sizes.delete(url);
			this.#total -= prev;
		}
	}

	async #removeNow(url: string) {
		const cache = await this.storage.open(this.name);
		await cache.delete(url);
		if (this.#sizes !== null) {
			const prev = this.#sizes.get(url);
			if (prev !== undefined) {
				this.#sizes.delete(url);
				this.#total -= prev;
			}
		}
	}

	async #store(url: string, response: Response, size: number, budget: number) {
		const cache = await this.storage.open(this.name);
		const sizes = await this.#index(cache);
		const replaced = sizes.get(url) ?? 0;
		// 先腾挪再写入，避免瞬态超出上限；写入后总字节不超过 budget * TRIM_TARGET。
		if (this.#total - replaced + size > budget) {
			const target = budget * TRIM_TARGET;
			for (const oldest of [...sizes.keys()]) {
				if (this.#total - replaced + size <= target) break;
				if (oldest === url) continue;
				await this.#deleteEntry(cache, sizes, oldest);
			}
		}
		await this.#putWithEviction(cache, sizes, url, response);
		const prev = sizes.get(url);
		if (prev !== undefined) {
			this.#total -= prev;
			sizes.delete(url);
		}
		sizes.set(url, size);
		this.#total += size;
	}

	async #putWithEviction(cache: Cache, sizes: Map<string, number>, url: string, response: Response) {
		let current = response;
		while (true) {
			const backup = sizes.size > 0 ? current.clone() : null;
			try {
				await cache.put(url, current);
				void backup?.body?.cancel().catch(() => {});
				return;
			} catch (error) {
				if (!isQuotaError(error) || sizes.size === 0 || !backup) {
					void backup?.body?.cancel().catch(() => {});
					throw error;
				}
				// 浏览器实际配额收紧导致写入报 QuotaExceededError：主动腾出至少一半旧缓存后重试。
				const drop = Math.max(1, Math.ceil(sizes.size / 2));
				let removed = 0;
				for (const oldest of [...sizes.keys()]) {
					if (removed >= drop) break;
					await this.#deleteEntry(cache, sizes, oldest);
					removed++;
				}
				current = backup;
			}
		}
	}
}

function isQuotaError(error: unknown): boolean {
	return (
		typeof error === 'object' &&
		error !== null &&
		'name' in error &&
		(error as { name: unknown }).name === 'QuotaExceededError'
	);
}

async function entrySize(cache: Cache, key: Request | string): Promise<number> {
	const response = await cache.match(key);
	return Number(response?.headers.get('content-length')) || 0;
}
