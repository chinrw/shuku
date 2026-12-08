// 书库首页壳层缓存：在 `/` 内翻页/筛选/排序时复用分类、新书数、收藏标签和书库名，
// 通过单调代次与短有效期防止跨路由、清缓存或登出后晚到响应回填过期数据。
import type { Category } from './api';

export interface LibraryShell {
	categories: Category[];
	newCount: number;
	pinnedTags: string[];
	libraryName: string;
}

/** 首页壳层缓存短有效期（毫秒），防止长期停留在 `/` 导航时 `newCount` 等无限期陈旧。 */
export const LIBRARY_SHELL_TTL_MS = 30_000;

let cached: LibraryShell | null = null;
let cachedAt = 0;
let currentGen = 0;

export function currentLibraryShellGeneration(): number {
	return currentGen;
}

/**
 * 仅停留在书库页 `/` 内且未超过短有效期时复用缓存；
 * 跨路由进入或缓存过期时递增代次并清空缓存，彻底隔离此前的在途旧加载。
 */
export function getLibraryShell(fromPathname: string | null, now = Date.now()): LibraryShell | null {
	if (fromPathname !== '/' || (cached !== null && now - cachedAt >= LIBRARY_SHELL_TTL_MS)) {
		clearLibraryCache();
		return null;
	}
	return cached;
}

/** 仅当请求发起时的代次仍为当前代次时写入，避免清理、跨路由或登出后的在途响应回填。 */
export function setLibraryShell(generation: number, shell: LibraryShell, now = Date.now()): void {
	if (generation === currentGen) {
		cached = shell;
		cachedAt = now;
	}
}

export function clearLibraryCache(): void {
	currentGen++;
	cached = null;
	cachedAt = 0;
}

export function updateCachedCategories(categories: Category[]): void {
	if (cached) cached.categories = categories;
}
