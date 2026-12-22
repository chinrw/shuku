import { describe, expect, it } from 'vitest';
import { parseSettings, resolveTurnDirection } from './settings.svelte';

describe('reader direction and split settings', () => {
	it('resolves turn direction independently from book direction', () => {
		expect(resolveTurnDirection('rtl', 'follow')).toBe('rtl');
		expect(resolveTurnDirection('ltr', 'follow')).toBe('ltr');
		expect(resolveTurnDirection('rtl', 'ltr')).toBe('ltr');
		expect(resolveTurnDirection('rtl', 'rtl')).toBe('rtl');
		expect(resolveTurnDirection('ltr', 'rtl')).toBe('rtl');
		expect(resolveTurnDirection('ltr', 'ltr')).toBe('ltr');
	});

	it('preserves legacy saved direction while defaulting turnDirection to follow', () => {
		const legacy = parseSettings(JSON.stringify({ direction: 'ltr', splitWide: false }));
		expect(legacy.direction).toBe('ltr');
		expect(legacy.turnDirection).toBe('follow');
		expect(resolveTurnDirection(legacy.direction, legacy.turnDirection)).toBe('ltr');
		expect(legacy.splitWide).toBe(false);
		expect(legacy.bookDirection).toEqual({});
		expect(legacy.bookSplitWide).toEqual({});
	});

	it('parses valid decoupled turnDirection and per-book overrides and rejects invalid entries', () => {
		const parsed = parseSettings(
			JSON.stringify({
				direction: 'rtl',
				turnDirection: 'ltr',
				bookDirection: {
					'12': 'ltr',
					'34': 'rtl',
					'0': 'ltr',
					'-5': 'rtl',
					bad: 'ltr',
					'56': 'diagonal'
				},
				bookSplitWide: {
					'12': false,
					'34': true,
					'0': false,
					'-1': true,
					'78': 'yes'
				}
			})
		);
		expect(parsed.direction).toBe('rtl');
		expect(parsed.turnDirection).toBe('ltr');
		expect(parsed.bookDirection).toEqual({ 12: 'ltr', 34: 'rtl' });
		expect(parsed.bookSplitWide).toEqual({ 12: false, 34: true });
	});

	it('falls back to safe defaults on corrupt JSON or wrong field types', () => {
		const broken = parseSettings('{not-json');
		expect(broken.direction).toBe('rtl');
		expect(broken.turnDirection).toBe('follow');
		expect(broken.splitWide).toBe(true);
		expect(broken.bookDirection).toEqual({});
		expect(broken.bookSplitWide).toEqual({});

		const wrongTypes = parseSettings(
			JSON.stringify({
				direction: 'up',
				turnDirection: 123,
				bookDirection: ['ltr'],
				bookSplitWide: 'off'
			})
		);
		expect(wrongTypes.direction).toBe('rtl');
		expect(wrongTypes.turnDirection).toBe('follow');
		expect(wrongTypes.bookDirection).toEqual({});
		expect(wrongTypes.bookSplitWide).toEqual({});
		expect(wrongTypes.groupEditions).toBe(true);
	});

	it('defaults groupEditions to true and validates persisted values', () => {
		expect(parseSettings(null).groupEditions).toBe(true);
		expect(parseSettings(JSON.stringify({ groupEditions: false })).groupEditions).toBe(false);
		expect(parseSettings(JSON.stringify({ groupEditions: true })).groupEditions).toBe(true);
		expect(parseSettings(JSON.stringify({ groupEditions: 'false' })).groupEditions).toBe(true);
	});
});
