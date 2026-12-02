import { render } from 'svelte/server';
import { expect, test } from 'vitest';
import ArchivePage from '../routes/a/[id]/+page.svelte';
import SeriesPage from '../routes/s/[id]/+page.svelte';
import type { ArchiveDetail, Progress } from './api';

const book = {
	id: 7, title: '第一卷', page_count: 10, is_new: false, cover_url: '', date_added: 0,
	source_url: null, tags: [], categories: [], series: null, summary: '', file_size: 0,
	path: '1.cbz', missing: false, deletable: false
};

function archivePage(progress: Progress | null) {
	const archive: ArchiveDetail = { ...book, progress };
	return render(ArchivePage, { props: { data: { archive, pages: [], categories: [] } } }).body;
}

test('only the explicit start-over link pins the detail page reader position', () => {
	const reading = archivePage({ page: 5, client_time: 100, finished: false });
	expect(reading.match(/href="\/a\/7\/read"/g)).toHaveLength(2);
	expect(reading).toMatch(/href="\/a\/7\/read\?page=0"[^>]*>从头</);
	expect(reading).not.toContain('read?page=5');
	const unread = archivePage(null);
	expect(unread.match(/href="\/a\/7\/read"/g)).toHaveLength(2);
	expect(unread).not.toContain('read?page=');
});

test('series completion counts use the flag, not the current reading position', () => {
	const completed = { ...book, progress: { page: 2, finished: true, client_time: 1 } };
	const series = (items: typeof completed[]) => render(SeriesPage, {
		props: { data: { fetchedAt: Date.now(), series: { id: 1, name: '书', items } } }
	}).body;
	expect(series([completed])).toContain('读完 1 卷');
	expect(series([{ ...book, progress: { page: 9, finished: false, client_time: 2 } }])).not.toContain('读完 1 卷');
});
