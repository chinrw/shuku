import { render } from 'svelte/server';
import { expect, test } from 'vitest';
import ArchivePage from '../routes/a/[id]/+page.svelte';
import SeriesPage from '../routes/s/[id]/+page.svelte';
import RecentRow from './RecentRow.svelte';
import type { ArchiveDetail, ArchiveItem, Progress, SeriesUnit } from './api';

const book = {
	id: 7, title: '第一卷', page_count: 10, is_new: false, cover_url: '', date_added: 0,
	source_url: null, tags: [], categories: [], series: null, summary: '', file_size: 0,
	path: '1.cbz', missing: false, deletable: false
};

function archivePage(progress: Progress | null, series: ArchiveDetail['series'] = null) {
	const archive: ArchiveDetail = { ...book, progress, series };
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

test('archive detail next link matches confirmed unit or falls back to 本', () => {
	expect(archivePage(null, { id: 10, name: '新作品', previous: null, next: 8, unit: 'chapter' })).toContain('>下一话<');
	expect(archivePage(null, { id: 11, name: '卷作', previous: null, next: 8, unit: 'volume' })).toContain('>下一卷<');
	expect(archivePage(null, { id: 12, name: '杂作', previous: null, next: 8, unit: null })).toContain('>下一本<');
});

test('series completion counts use the flag and display confirmed unit or neutral 本', () => {
	const completed: ArchiveItem = { ...book, progress: { page: 2, finished: true, client_time: 1 } };
	const series = (items: ArchiveItem[], unit: SeriesUnit | null) =>
		render(SeriesPage, {
			props: { data: { fetchedAt: Date.now(), series: { id: 1, name: '书', unit, items } } }
		}).body.replace(/<!--[\s\S]*?-->/g, '');
	expect(series([completed], 'volume')).toContain('共 1 卷，读完 1 卷');
	expect(series([{ ...book, progress: { page: 9, finished: false, client_time: 2 } }], 'volume')).not.toContain('读完 1 卷');
	expect(series([completed, { ...book, id: 8, progress: null }], 'chapter')).toContain('共 2 话，读完 1 话');
	expect(series([completed, { ...book, id: 8, progress: null }], null)).toContain('共 2 本，读完 1 本');
});

test('recent row shows work-level links and series resume targets when grouped, while keeping single books unchanged', () => {
	const midChapter: ArchiveItem = {
		...book,
		id: 103,
		title: '新作品 第03话',
		page_count: 20,
		progress: { page: 4, client_time: Date.now(), finished: false },
		series: { id: 10, name: '新作品', volume: 3, volumes: 11, unit: 'chapter' }
	};
	const midHtml = render(RecentRow, { props: { items: [midChapter], grouped: true, ondetail: () => {} } }).body;
	expect(midHtml).toContain('href="/a/103/read"');
	expect(midHtml).toContain('href="/s/10"');
	expect(midHtml).toMatch(/href="\/s\/10"[^>]*>新作品</);
	expect(midHtml).toContain('>第03话<');
	expect(midHtml).toContain('5/20');
	expect(midHtml).not.toContain('新作品 第03话</');

	const finishedWithNext: ArchiveItem = {
		...midChapter,
		progress: { page: 19, client_time: Date.now(), finished: true },
		resume: { id: 104, title: '新作品 第04话', page_count: 22, progress: null, cover_url: '/cover/104' }
	};
	const nextHtml = render(RecentRow, { props: { items: [finishedWithNext], grouped: true, ondetail: () => {} } }).body;
	expect(nextHtml).toContain('href="/a/104/read"');
	expect(nextHtml).toContain('src="/cover/104"');
	expect(nextHtml).toMatch(/href="\/s\/10"[^>]*>新作品</);
	expect(nextHtml).toContain('接着 第04话');
	expect(nextHtml).not.toContain('读完');

	const finishedLast: ArchiveItem = {
		...midChapter,
		id: 111,
		title: '新作品 第11话',
		progress: { page: 19, client_time: Date.now(), finished: true }
	};
	const lastHtml = render(RecentRow, { props: { items: [finishedLast], grouped: true, ondetail: () => {} } }).body;
	expect(lastHtml).toContain('href="/a/111/read"');
	expect(lastHtml).toContain('读完');

	const ungroupedHtml = render(RecentRow, { props: { items: [midChapter], grouped: false, ondetail: () => {} } }).body;
	expect(ungroupedHtml).toContain('href="/a/103/read"');
	expect(ungroupedHtml).toContain('<button');
	expect(ungroupedHtml).toContain('>新作品 第03话</button>');
	expect(ungroupedHtml).not.toContain('href="/s/10"');
});
