import type {
	MetadataSettings,
	TranslationApplyResult,
	TranslationStatus,
	TranslationUpdateResult
} from './admin';
import { bytes, count } from './format';
import { ago } from './time';

export const DEFAULT_TRANSLATION_URL =
	'https://github.com/EhTagTranslation/Database/releases/latest/download/db.text.json';

export type TranslationConfig = MetadataSettings['translation'];

export function translationSettingsChanged(
	current: TranslationConfig,
	saved: TranslationConfig | null
): boolean {
	if (!saved) return false;
	return (
		current.enabled !== saved.enabled ||
		current.auto_update !== saved.auto_update ||
		current.url.trim() !== saved.url.trim()
	);
}

export function formatTranslationStatusLine(
	status: TranslationStatus,
	now = Date.now()
): string | null {
	if (status.entries == null) return null;
	const timePart = status.updated_at != null ? ` · 更新于 ${ago(status.updated_at, now)}` : '';
	return `已载入 ${count(status.entries)} 条翻译${timePart}（${status.path}）`;
}

export function formatTranslationUpdateMessage(result: TranslationUpdateResult): string {
	if (result.updated) {
		return `已更新翻译库：${count(result.entries)} 条（${bytes(result.size_bytes)}）`;
	}
	return `翻译库已是最新：${count(result.entries)} 条（${bytes(result.size_bytes)}）`;
}

export function formatTranslationApplySummary(result: TranslationApplyResult): string {
	if (result.tags_matched === 0) {
		return '存量标签已是最新，无需翻译。';
	}
	const merged =
		result.tags_merged > 0 ? `，其中 ${count(result.tags_merged)} 个将与已有中文标签合并` : '';
	const mergedDone =
		result.tags_merged > 0 ? `（合并 ${count(result.tags_merged)} 个已有标签）` : '';
	if (result.dry_run) {
		return `预计翻译 ${count(result.tags_matched)} 个标签，涉及 ${count(result.archives_affected)} 本书${merged}。`;
	}
	return `已完成：翻译 ${count(result.tags_matched)} 个标签，涉及 ${count(result.archives_affected)} 本书${mergedDone}。`;
}
