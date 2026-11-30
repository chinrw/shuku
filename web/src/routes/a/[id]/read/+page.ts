import { redirect } from '@sveltejs/kit';
import { archive, categories, pages } from '#lib/api.ts';
import { orNotFound, parseId } from '#lib/load.ts';
import type { PageLoad } from './$types';

export const load: PageLoad = async ({ fetch, params, url }) => {
	const id = parseId(params.id);
	const [book, list, categoryList] = await orNotFound(
		Promise.all([archive(fetch, id), pages(fetch, id), categories(fetch)])
	);
	if (book.id !== id) redirect(307, `/a/${book.id}/read${url.search}`);
	if (book.missing) redirect(307, `/a/${id}`);
	const requested = Number(url.searchParams.get('page') ?? book.progress?.page ?? 0);
	const last = Math.max(list.pages.length - 1, 0);
	const start = Number.isInteger(requested) ? Math.min(Math.max(requested, 0), last) : 0;
	return {
		archive: book,
		pages: list.pages,
		webtoon: list.webtoon,
		start,
		secondHalf: url.searchParams.get('half') === '2',
		// 书库抽屉的“详情”按钮打开阅读器时直接弹出详情面板。
		detail: url.searchParams.get('panel') === 'detail',
		categories: categoryList
	};
};
