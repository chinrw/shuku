import { redirect } from '@sveltejs/kit';
import { loadArchive, parseId } from '#lib/load.ts';
import type { PageLoad } from './$types';

export const load: PageLoad = async ({ fetch, params, url }) => {
	const id = parseId(params.id);
	const [book, list, categoryList] = await loadArchive(fetch, id);
	if (book.id !== id) redirect(307, `/a/${book.id}${url.search}`);
	return { archive: book, pages: list.pages, categories: categoryList };
};
