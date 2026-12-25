// Cross-tab synchronization over BroadcastChannel (with storage-event fallback for settings).
// Keeps themes, motion/device settings, saved tags, and logout cache invalidation consistent
// across open tabs of the same origin without polling or breaking Service Worker invariants.

export const SYNC_CHANNEL = 'shuku-sync';
export const SETTINGS_STORAGE_KEY = 'shuku.settings';

export type CrossTabPayload =
	| { type: 'settings'; raw: string }
	| { type: 'saved-tags'; tags: string[] }
	| { type: 'logout' };

interface WireEnvelope {
	sender: string;
	payload: CrossTabPayload;
}

const TAB_ID =
	typeof crypto !== 'undefined' && typeof crypto.randomUUID === 'function'
		? crypto.randomUUID()
		: `${Date.now().toString(36)}-${Math.random().toString(36).slice(2)}`;

let outboundChannel: BroadcastChannel | null = null;

function getOutboundChannel(): BroadcastChannel | null {
	if (typeof BroadcastChannel !== 'function') return null;
	if (outboundChannel) return outboundChannel;
	try {
		outboundChannel = new BroadcastChannel(SYNC_CHANNEL);
		return outboundChannel;
	} catch {
		return null;
	}
}

function isValidPayload(value: unknown): value is CrossTabPayload {
	if (!value || typeof value !== 'object') return false;
	const candidate = value as Record<string, unknown>;
	if (candidate.type === 'logout') return true;
	if (candidate.type === 'settings' && typeof candidate.raw === 'string') return true;
	if (
		candidate.type === 'saved-tags' &&
		Array.isArray(candidate.tags) &&
		candidate.tags.every((tag) => typeof tag === 'string')
	) {
		return true;
	}
	return false;
}

/** Broadcast a state change to sibling tabs on the same origin. Never throws. */
export function broadcastCrossTab(payload: CrossTabPayload): void {
	const channel = getOutboundChannel();
	if (!channel) return;
	try {
		const envelope: WireEnvelope = { sender: TAB_ID, payload };
		channel.postMessage(envelope);
	} catch {
		// Ignore closed/unavailable channels in restricted environments.
	}
}

/** Subscribe to sibling-tab sync messages via BroadcastChannel and `storage` events. */
export function subscribeCrossTab(onPayload: (payload: CrossTabPayload) => void): () => void {
	let inbound: BroadcastChannel | null = null;
	if (typeof BroadcastChannel === 'function') {
		try {
			inbound = new BroadcastChannel(SYNC_CHANNEL);
			inbound.onmessage = (event: MessageEvent) => {
				const data = event.data as Partial<WireEnvelope> | null;
				if (!data || typeof data !== 'object' || data.sender === TAB_ID) return;
				if (isValidPayload(data.payload)) onPayload(data.payload);
			};
		} catch {
			inbound = null;
		}
	}

	const onStorage = (event: StorageEvent) => {
		if (event.key === SETTINGS_STORAGE_KEY && typeof event.newValue === 'string') {
			onPayload({ type: 'settings', raw: event.newValue });
		}
	};
	if (typeof window !== 'undefined' && typeof window.addEventListener === 'function') {
		window.addEventListener('storage', onStorage);
	}

	return () => {
		if (inbound) {
			try {
				inbound.close();
			} catch {
				// Ignore close errors.
			}
			inbound = null;
		}
		if (typeof window !== 'undefined' && typeof window.removeEventListener === 'function') {
			window.removeEventListener('storage', onStorage);
		}
	};
}

/** Close the cached outbound channel (primarily for test isolation). */
export function resetCrossTabChannel(): void {
	if (outboundChannel) {
		try {
			outboundChannel.close();
		} catch {
			// Ignore close errors.
		}
		outboundChannel = null;
	}
}
