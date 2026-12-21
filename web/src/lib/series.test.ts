import { describe, expect, it } from 'vitest';
import type { ArchiveItem } from './api';
import { forAll } from './prop.test-util';
import {
	finishedSeriesEntryLabel,
	firstSeriesEntryLabel,
	formatSeriesCount,
	nextSeriesEntryLabel,
	nextVolume,
	previousSeriesEntryLabel,
	seriesEntryLabel,
	seriesUnitWord
} from './series';

function volume(
	id: number,
	progress: [page: number, time: number, finished?: boolean] | null,
	pageCount = 10
): ArchiveItem {
	return {
		id,
		title: `第${id}卷`,
		page_count: pageCount,
		is_new: false,
		progress: progress && {
			page: progress[0],
			client_time: progress[1],
			finished: progress[2] ?? progress[0] + 1 >= pageCount
		},
		cover_url: '',
		date_added: 0,
		source_url: null,
		tags: [],
		categories: [],
		series: null
	};
}

describe('nextVolume', () => {
	it('starts from the first volume when none has been read', () => {
		expect(nextVolume([volume(1, null), volume(2, null)])?.id).toBe(1);
	});

	it('continues the most recently read volume until it is finished', () => {
		const volumes = [volume(1, [9, 100]), volume(2, [3, 200]), volume(3, null)];
		expect(nextVolume(volumes)?.id).toBe(2);
	});

	it('resumes the current page of a reread even when the volume was finished before', () => {
		const rereading = volume(1, [2, 300, true]);
		expect(nextVolume([rereading, volume(2, null)])?.id).toBe(1);
	});

	it('WEB-6d: stays on a last-page volume when finished was manually cleared', () => {
		const unmarked = volume(1, [9, 300, false]);
		expect(nextVolume([unmarked, volume(2, null)])?.id).toBe(1);
	});

	it('moves on to the next volume after finishing one', () => {
		const volumes = [volume(1, [9, 100]), volume(2, [9, 300]), volume(3, [2, 50])];
		expect(nextVolume(volumes)?.id).toBe(3);
	});

	it('stays on the last volume when the whole series is finished', () => {
		expect(nextVolume([volume(1, [9, 100]), volume(2, [9, 200])])?.id).toBe(2);
	});

	it('breaks equal client_time ties by descending archive id, matching /api/recent', () => {
		// 同一时刻读完两话时，以归档 ID 较大者为最近阅读；若它已读完则续读其后一话。
		expect(nextVolume([volume(10, [9, 200]), volume(20, [9, 200]), volume(30, null)])?.id).toBe(30);
		// 归档 ID 与系列顺序不同时仍按 ID 较大者决定最近读过的一话，未读完则停在该话。
		expect(nextVolume([volume(30, [4, 200]), volume(10, [9, 200]), volume(20, null)])?.id).toBe(30);
		// 同时间戳下 ID 较大者正在重读前页，仍留在它本身不跳过。
		expect(nextVolume([volume(10, [9, 200, true]), volume(20, [2, 200, true]), volume(30, null)])?.id).toBe(20);
	});

	it('property: advances only when the most recently read volume is finished at its last page', () => {
		forAll(
			'series-next-volume',
			(rng) =>
				rng.array(0, 8, (r) => {
					const pageCount = r.int(1, 20);
					const hasProgress = r.bool(0.6);
					const page = r.int(0, pageCount - 1);
					const time = r.int(1, 20);
					const finished = r.bool();
					return { pageCount, progress: hasProgress ? ([page, time, finished] as [number, number, boolean]) : null };
				}),
			(specs) => {
				const volumes = specs.map((s, idx) => volume((idx * 7 + 3) % 29 + idx * 30 + 1, s.progress, s.pageCount));
				const picked = nextVolume(volumes);
				if (volumes.length === 0) {
					expect(picked).toBeUndefined();
					return;
				}
				const read = volumes
					.map((v, i) => ({ v, i }))
					.filter(({ v }) => v.progress !== null);
				if (read.length === 0) {
					expect(picked?.id).toBe(volumes[0].id);
					return;
				}
				let latest = read[0];
				for (const item of read.slice(1)) {
					const time = item.v.progress!.client_time;
					const best = latest.v.progress!.client_time;
					if (time > best || (time === best && item.v.id > latest.v.id)) latest = item;
				}
				const advance =
					latest.v.progress!.finished && latest.v.progress!.page + 1 >= latest.v.page_count;
				const expected = advance ? (volumes[latest.i + 1] ?? latest.v) : latest.v;
				expect(picked?.id).toBe(expected.id);
			},
			{ runs: 250 }
		);
	});
});

describe('series labels and units', () => {
	it('strips only a matching series prefix', () => {
		expect(seriesEntryLabel('新作品', '新作品 第04话')).toBe('第04话');
		expect(seriesEntryLabel('朱丽叶', '朱丽叶 第1卷')).toBe('第1卷');
		expect(seriesEntryLabel('姐姐', '姐姐 0001_1.姐姐1')).toBe('0001_1.姐姐1');
		expect(seriesEntryLabel('Some Work', 'two')).toBe('two');
	});

	it('maps confirmed units to 卷/话 and unknown units to neutral 本', () => {
		expect(seriesUnitWord('volume')).toBe('卷');
		expect(seriesUnitWord('chapter')).toBe('话');
		expect(seriesUnitWord(null)).toBe('本');
		expect(seriesUnitWord(undefined)).toBe('本');
		expect(formatSeriesCount(11, 'chapter')).toBe('11 话');
		expect(formatSeriesCount(3, 'volume')).toBe('3 卷');
		expect(formatSeriesCount(580, null)).toBe('580 本');
		expect(previousSeriesEntryLabel('chapter')).toBe('上一话');
		expect(previousSeriesEntryLabel('volume')).toBe('上一卷');
		expect(previousSeriesEntryLabel(null)).toBe('上一本');
		expect(nextSeriesEntryLabel('chapter')).toBe('下一话');
		expect(nextSeriesEntryLabel('volume')).toBe('下一卷');
		expect(nextSeriesEntryLabel(null)).toBe('下一本');
		expect(firstSeriesEntryLabel('chapter')).toBe('已是这一话第一页');
		expect(firstSeriesEntryLabel('volume')).toBe('已是这一卷第一页');
		expect(firstSeriesEntryLabel(null)).toBe('已是这一本第一页');
		expect(firstSeriesEntryLabel(undefined)).toBe('已是这一本第一页');
		expect(finishedSeriesEntryLabel('chapter')).toBe('这一话读完了');
		expect(finishedSeriesEntryLabel('volume')).toBe('这一卷读完了');
		expect(finishedSeriesEntryLabel(null)).toBe('这一本读完了');
	});
});
