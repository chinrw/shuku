import type { ArchiveItem, SeriesUnit } from './api';

/**
 * 系列页“继续阅读”打开的那一本：最近读过的一本没读完就接着读它，读完了就读下一本；
 * 一本都没读过时从第一本开始。最后一本也读完了时还是最后一本。
 */
export function nextVolume(volumes: ArchiveItem[]): ArchiveItem | undefined {
	let latest = -1;
	volumes.forEach((volume, index) => {
		const time = volume.progress?.client_time;
		if (
			time !== undefined &&
			(latest < 0 ||
				time > volumes[latest].progress!.client_time ||
				(time === volumes[latest].progress!.client_time && volume.id > volumes[latest].id))
		) {
			latest = index;
		}
	});
	if (latest < 0) return volumes[0];
	const volume = volumes[latest];
	// 重读已读完的归档时页码在前面，应留在当前归档继续重读；停在末页但被手动取消读完也不应跳过。
	const finished = volume.progress!.finished && volume.progress!.page + 1 >= volume.page_count;
	return finished ? (volumes[latest + 1] ?? volume) : volume;
}

/** 标题去掉前面的系列名：“作品 第1卷”显示成“第1卷”，“作品 第01话”显示成“第01话”，“作品 032”显示成“032”。 */
export function seriesEntryLabel(seriesName: string, title: string): string {
	const prefix = `${seriesName} `;
	return title.startsWith(prefix) ? title.slice(prefix.length) : title;
}

/** 系列有明确单位时用“卷”或“话”，无依据或混杂时用中性的“本”。 */
export function seriesUnitWord(unit?: SeriesUnit | null): '卷' | '话' | '本' {
	if (unit === 'volume') return '卷';
	if (unit === 'chapter') return '话';
	return '本';
}

export function formatSeriesCount(count: number, unit?: SeriesUnit | null): string {
	return `${count} ${seriesUnitWord(unit)}`;
}

export function previousSeriesEntryLabel(unit?: SeriesUnit | null): string {
	return `上一${seriesUnitWord(unit)}`;
}

export function nextSeriesEntryLabel(unit?: SeriesUnit | null): string {
	return `下一${seriesUnitWord(unit)}`;
}

export function firstSeriesEntryLabel(unit?: SeriesUnit | null): string {
	return `已是这一${seriesUnitWord(unit)}第一页`;
}

export function finishedSeriesEntryLabel(unit?: SeriesUnit | null): string {
	return `这一${seriesUnitWord(unit)}读完了`;
}
