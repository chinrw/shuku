// 书库首页壳层缓存：在 `/` 内翻页/筛选/排序时复用分类、新书数、收藏标签和书库名，
// 通过单调代次防止清缓存或登出后晚到响应回填过期数据。
import type { Category } from './api';

export interface LibraryShell {
	categories: Category[];
	newCount: number;
	pinnedTags: string[];
	libraryName: string;
}

let cached: LibraryShell | null = null;
let currentGen = 0;

export function currentLibraryShellGeneration(): number {
	return currentGen;
}

/** 仅停留在书库页 `/` 内导航时复用缓存；跨路由进入时清空并返回 `null`。 */
export function getLibraryShell(fromPathname: string | null): LibraryShell | null {
	if (fromPathname !== '/') {
		cached = null;
		return null;
	}
	return cached;
}

/** 仅当请求发起时的代次仍为当前代次时写入，避免清理或登出后的在途响应回填。 */
export function setLibraryShell(generation: number, shell: LibraryShell): void {
	if (generation === currentGen) cached = shell;
}

export function clearLibraryCache(): void {
	currentGen++;
	cached = null;
}

export function updateCachedCategories(categories: Category[]): void {
	if (cached) cached.categories = categories;
}
