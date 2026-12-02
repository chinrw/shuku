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
	return {
		archive: book,
		pages: list.pages,
		webtoon: list.webtoon,
		// 书库抽屉的“详情”按钮打开阅读器时直接弹出详情面板。
		detail: url.searchParams.get('panel') === 'detail',
		categories: categoryList
	};
};
