import { afterEach, describe, expect, it, vi } from 'vitest';
import {
	broadcastCrossTab,
	resetCrossTabChannel,
	SETTINGS_STORAGE_KEY,
	subscribeCrossTab,
	SYNC_CHANNEL,
	type CrossTabPayload
} from './crossTab';

class FakeBroadcastChannel {
	static channels = new Map<string, Set<FakeBroadcastChannel>>();
	readonly name: string;
	onmessage: ((event: MessageEvent) => void) | null = null;
	closed = false;

	constructor(name: string) {
		this.name = name;
		let set = FakeBroadcastChannel.channels.get(name);
		if (!set) {
			set = new Set();
			FakeBroadcastChannel.channels.set(name, set);
		}
		set.add(this);
	}

	postMessage(data: unknown): void {
		if (this.closed) return;
		const peers = FakeBroadcastChannel.channels.get(this.name);
		if (!peers) return;
		for (const peer of peers) {
			if (peer === this || peer.closed) continue;
			peer.onmessage?.({ data } as MessageEvent);
		}
	}

	close(): void {
		this.closed = true;
		FakeBroadcastChannel.channels.get(this.name)?.delete(this);
	}
}

afterEach(() => {
	resetCrossTabChannel();
	FakeBroadcastChannel.channels.clear();
	vi.unstubAllGlobals();
	vi.restoreAllMocks();
});

describe('cross-tab BroadcastChannel and storage sync', () => {
	it('delivers settings, saved-tags, and logout payloads across tabs while ignoring self echoes', () => {
		vi.stubGlobal('BroadcastChannel', FakeBroadcastChannel);
		const win = new EventTarget();
		vi.stubGlobal('window', win);

		const received: CrossTabPayload[] = [];
		const stop = subscribeCrossTab((payload) => received.push(payload));

		// Self-originated broadcast via broadcastCrossTab shares TAB_ID and is ignored by the same tab.
		broadcastCrossTab({ type: 'logout' });
		expect(received).toEqual([]);

		// Peer tab broadcast on the same channel is delivered.
		const peer = new FakeBroadcastChannel(SYNC_CHANNEL);
		peer.postMessage({
			sender: 'other-tab',
			payload: { type: 'settings', raw: JSON.stringify({ theme: 'graphite', motion: 'off' }) }
		});
		peer.postMessage({
			sender: 'other-tab',
			payload: { type: 'saved-tags', tags: ['artist:alpha', 'group:beta'] }
		});
		peer.postMessage({ sender: 'other-tab', payload: { type: 'logout' } });
		// Malformed payload is ignored safely.
		peer.postMessage({ sender: 'other-tab', payload: { type: 'saved-tags', tags: [123] } });

		expect(received).toEqual([
			{ type: 'settings', raw: JSON.stringify({ theme: 'graphite', motion: 'off' }) },
			{ type: 'saved-tags', tags: ['artist:alpha', 'group:beta'] },
			{ type: 'logout' }
		]);

		// Storage event fallback also delivers settings updates.
		const storageEvent = Object.assign(new Event('storage'), {
			key: SETTINGS_STORAGE_KEY,
			newValue: JSON.stringify({ theme: 'ehentai' })
		});
		win.dispatchEvent(storageEvent);
		expect(received).toHaveLength(4);
		expect(received[3]).toEqual({ type: 'settings', raw: JSON.stringify({ theme: 'ehentai' }) });

		stop();
		peer.postMessage({ sender: 'other-tab', payload: { type: 'logout' } });
		expect(received).toHaveLength(4);
		peer.close();
	});

	it('updates Settings.applyRemote() without overwriting transient ungroupForBatch and preserves SavedTags pending ops', async () => {
		vi.resetModules();
		vi.stubGlobal('BroadcastChannel', FakeBroadcastChannel);
		const { settings } = await import('./settings.svelte');
		const { savedTagStore } = await import('./savedTags.svelte');

		const prefs = settings();
		prefs.ungroupForBatch = true;
		prefs.applyRemote(JSON.stringify({ theme: 'catppuccin-mocha', motion: 'off', view: 'list' }));
		expect(prefs.theme).toBe('catppuccin-mocha');
		expect(prefs.motion).toBe('off');
		expect(prefs.view).toBe('list');
		expect(prefs.ungroupForBatch).toBe(true);

		const gate = Promise.withResolvers<Response>();
		vi.stubGlobal('fetch', vi.fn(() => gate.promise));
		const store = savedTagStore();
		store.applyRemote(['artist:a']);
		expect(store.tags).toEqual(['artist:a']);

		// Start optimistic local toggle, then receive a sibling tab's saved-tags update.
		store.toggle('artist:local');
		expect(store.tags).toEqual(['artist:a', 'artist:local']);
		store.applyRemote(['artist:a', 'artist:remote']);
		expect(store.tags).toEqual(['artist:a', 'artist:remote', 'artist:local']);

		gate.resolve(Response.json({ tags: ['artist:a', 'artist:remote', 'artist:local'] }));
		await Promise.resolve();
		await Promise.resolve();

		store.clear();
		expect(store.tags).toEqual([]);
	});

	it('degrades cleanly when BroadcastChannel is unavailable', () => {
		vi.stubGlobal('BroadcastChannel', undefined);
		const stop = subscribeCrossTab(() => {});
		expect(() => broadcastCrossTab({ type: 'logout' })).not.toThrow();
		expect(() => stop()).not.toThrow();
	});
});
