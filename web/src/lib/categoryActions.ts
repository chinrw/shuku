import { categories, setCategoryMember, type Category } from './api';
import { isMember, pending, pendingKey, setMember } from './membership.svelte';

let refreshing: Promise<Category[]> | undefined;
let changed = false;

// 分类本数是全库的。不同书的写入可以并发，刷新只留一个在途 GET；
// 期间又有写入时，丢掉这次旧结果，等最后一次写完后的列表。
export function refreshCategories(): Promise<Category[]> {
	if (refreshing) {
		changed = true;
		return refreshing;
	}
	return (refreshing = readLatest());
}

async function readLatest(): Promise<Category[]> {
	try {
		for (;;) {
			changed = false;
			try {
				const list = await categories(fetch);
				if (!changed) return list;
			} catch (error) {
				if (!changed) throw error;
			}
		}
	} finally {
		refreshing = undefined;
	}
}

/** 书签按钮和分类勾选共用一次乐观更新；只有写入失败才回滚，刷新本数失败时保留旧列表。 */
export async function toggleMember(archive: number, category: number, loaded: number[]) {
	const key = pendingKey(archive, category);
	if (pending.has(key)) return;
	const member = !isMember(archive, category, loaded);
	setMember(archive, category, member);
	pending.add(key);
	try {
		await setCategoryMember(category, archive, member);
	} catch (error) {
		setMember(archive, category, !member);
		throw error;
	} finally {
		pending.delete(key);
	}
	return refreshCategories().catch((error) => console.warn('刷新分类本数失败', error));
}
