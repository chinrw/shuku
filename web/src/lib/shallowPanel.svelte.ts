import { pushState, replaceState } from '$app/navigation';

export interface ShallowHistoryAdapter<S> {
	pushState: (url: string, state: S) => Promise<void> | void;
	replaceState: (url: string, state: S) => Promise<void> | void;
	back: () => void;
}

export interface ShallowPanelOptions<T, S> {
	/** Compare two shallow panel values for equality (defaults to `Object.is`). */
	equals?: (a: T | null, b: T | null) => boolean;
	/** Serialize a panel value (or `null` for base state) into SvelteKit `PageState`. */
	toState: (value: T | null) => S;
	/** History driver; defaults to SvelteKit's `pushState`/`replaceState` + `history.back()`. */
	adapter?: ShallowHistoryAdapter<S>;
	/**
	 * When true, a `syncFromHistory` mismatch occurring without a navigation or `popstate`
	 * (`moves === movesSeen`) is treated as `refreshAll()` clobbering `page.state` and is
	 * immediately re-asserted via `replaceState` instead of overwriting live UI state.
	 */
	preserveAcrossRefresh?: boolean;
}

const defaultAdapter: ShallowHistoryAdapter<App.PageState> = {
	pushState: (url, state) => pushState(url, state),
	replaceState: (url, state) => replaceState(url, state),
	back: () => history.back()
};

/**
 * Coordinates SvelteKit 3 async `pushState`/`replaceState`/`popstate` shallow history
 * for overlay panels, drawers, and mobile sheets so browser/system Back closes the panel
 * without leaving the route, rapid open->close awaits `pushState` before `history.back()`,
 * and `refreshAll()` cannot clobber live open/closed UI state.
 */
export class ShallowPanelController<T, S = App.PageState> {
	current = $state.raw<T | null>(null);
	readonly #equals: (a: T | null, b: T | null) => boolean;
	readonly #toState: (value: T | null) => S;
	readonly #adapter: ShallowHistoryAdapter<S>;
	readonly #preserveAcrossRefresh: boolean;
	#pendingOp: Promise<void> | null = null;
	#closing = false;
	#opSeq = 0;
	#afterClose: (() => void) | null = null;
	#historyValue: T | null = null;
	#initialized = false;
	#moves = 0;
	#movesSeen = 0;

	constructor(options: ShallowPanelOptions<T, S>) {
		this.#equals = options.equals ?? Object.is;
		this.#toState = options.toState;
		this.#adapter = (options.adapter ?? defaultAdapter) as ShallowHistoryAdapter<S>;
		this.#preserveAcrossRefresh = options.preserveAcrossRefresh ?? false;
	}

	/** Whether an asynchronous `pushState`/`replaceState` operation is still settling. */
	get isPending(): boolean {
		return this.#pendingOp !== null;
	}

	/** Whether a programmatic close is awaiting `pushState` or `history.back()` popstate. */
	get isClosing(): boolean {
		return this.#closing;
	}

	/** Record a real route navigation or `popstate` event so `syncFromHistory` distinguishes it from `refreshAll()`. */
	noteNavigation(): void {
		this.#moves += 1;
	}

	/** Synchronize controller state directly after a route navigation completes (`afterNavigate`). */
	resetFromNavigation(historyValue: T | null): void {
		this.#opSeq += 1;
		this.#closing = false;
		this.#afterClose = null;
		this.#historyValue = historyValue;
		this.#initialized = true;
		this.#movesSeen = this.#moves;
		this.current = historyValue;
	}

	#enqueue(opId: number, run: () => Promise<void> | void): void {
		const previous = this.#pendingOp;
		let work: Promise<void>;
		const runChained = async () => {
			if (previous) await previous;
			if (opId !== this.#opSeq) return;
			try {
				await run();
			} catch {
				// Ignore rejected/cancelled history mutations.
			}
		};
		let started: Promise<void>;
		if (previous) {
			started = runChained();
		} else {
			try {
				const result = run();
				started = result ? result.catch(() => {}) : Promise.resolve();
			} catch {
				started = Promise.resolve();
			}
		}
		work = started.finally(() => {
			if (this.#pendingOp === work) this.#pendingOp = null;
		});
		this.#pendingOp = work;
	}

	/**
	 * Open a shallow panel/drawer, pushing a history entry when opening from closed
	 * or replacing the active shallow entry when switching between panels.
	 */
	open(next: T, readHistory?: () => T | null): void {
		if (this.#equals(this.current, next) && !this.#closing) return;
		const historyNow = readHistory ? readHistory() : this.#historyValue;
		const wasClosed = this.current === null && historyNow === null && this.#pendingOp === null;
		const opId = ++this.#opSeq;
		this.#initialized = true;
		this.#closing = false;
		this.#afterClose = null;
		this.current = next;
		this.#enqueue(opId, () =>
			wasClosed
				? this.#adapter.pushState('', this.#toState(next))
				: this.#adapter.replaceState('', this.#toState(next))
		);
	}

	/** Replace the active shallow history entry in place (e.g. re-anchoring a drawer to a surviving edition). */
	replace(next: T, readHistory?: () => T | null): void {
		const historyNow = readHistory ? readHistory() : this.#historyValue;
		if (this.current === null && historyNow === null && this.#pendingOp === null) return;
		const opId = ++this.#opSeq;
		this.#initialized = true;
		this.#closing = false;
		this.#afterClose = null;
		this.current = next;
		this.#enqueue(opId, () => this.#adapter.replaceState('', this.#toState(next)));
	}

	/**
	 * Close the active shallow panel, awaiting any in-flight `pushState` before calling `history.back()`.
	 * Runs `then` after the shallow history entry has popped (or immediately if no entry exists).
	 */
	close(readHistory: () => T | null, then?: () => void): void {
		if (this.#closing) {
			if (then) this.#afterClose = then;
			return;
		}
		const historyNow = readHistory();
		if (this.current === null && historyNow === null && this.#pendingOp === null) {
			then?.();
			return;
		}
		const opId = ++this.#opSeq;
		this.current = null;
		this.#closing = true;
		this.#afterClose = then ?? null;
		const finish = () => {
			if (opId !== this.#opSeq) return;
			const currentHistory = readHistory();
			if (currentHistory !== null) {
				this.#historyValue = currentHistory;
				this.#adapter.back();
			} else {
				this.#closing = false;
				const next = this.#afterClose;
				this.#afterClose = null;
				next?.();
			}
		};
		if (this.#pendingOp) void this.#pendingOp.then(finish);
		else finish();
	}

	/**
	 * Synchronize with SvelteKit's reactive `route.state`. Call inside an `$effect` tracking `route.state`.
	 */
	syncFromHistory(historyValue: T | null, isSameRoute = true): void {
		if (this.#initialized && this.#equals(historyValue, this.#historyValue)) return;
		const wasInitialized = this.#initialized;
		this.#initialized = true;
		if (!isSameRoute) {
			this.#historyValue = historyValue;
			return;
		}
		if (
			wasInitialized &&
			this.#preserveAcrossRefresh &&
			!this.#closing &&
			this.#moves === this.#movesSeen &&
			!this.#equals(historyValue, this.current)
		) {
			this.#historyValue = historyValue;
			if (!this.#pendingOp) {
				const opId = ++this.#opSeq;
				const target = this.current;
				this.#enqueue(opId, () => this.#adapter.replaceState('', this.#toState(target)));
			}
			return;
		}
		this.#movesSeen = this.#moves;
		this.#historyValue = historyValue;
		if (historyValue !== null) {
			if (!this.#closing) this.current = historyValue;
			return;
		}
		this.#closing = false;
		this.current = null;
		const next = this.#afterClose;
		this.#afterClose = null;
		next?.();
	}
}
