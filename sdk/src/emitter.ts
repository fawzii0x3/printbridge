// eslint-disable-next-line @typescript-eslint/no-explicit-any
type Listener = (...args: any[]) => void;

/** Minimal typed event emitter. A throwing listener never breaks the others. */
export class Emitter<Events extends { [K in keyof Events]: Listener }> {
  private listeners = new Map<keyof Events, Set<Listener>>();
  /** Events emitted while nobody listened, kept for the first listener. */
  private missed: Map<keyof Events, unknown[][]> | null;

  /**
   * @param replay Keep events that nobody listened to and hand them to the
   *   first listener added for that event. Job and batch handles use this:
   *   the agent can report progress before the caller has had a chance to
   *   subscribe to the handle it was just given.
   */
  constructor(replay = false) {
    this.missed = replay ? new Map() : null;
  }

  on<E extends keyof Events>(event: E, handler: Events[E]): this {
    let set = this.listeners.get(event);
    if (!set) {
      set = new Set();
      this.listeners.set(event, set);
    }
    set.add(handler);

    const missed = this.missed?.get(event);
    if (missed) {
      this.missed!.delete(event);
      for (const args of missed) {
        // A once() listener removes itself after the first event.
        if (!set.has(handler)) break;
        this.call(event, handler, args);
      }
    }
    return this;
  }

  once<E extends keyof Events>(event: E, handler: Events[E]): this {
    const wrapper = ((...args: unknown[]) => {
      this.off(event, wrapper);
      handler(...args);
    }) as Events[E];
    return this.on(event, wrapper);
  }

  off<E extends keyof Events>(event: E, handler: Events[E]): this {
    this.listeners.get(event)?.delete(handler);
    return this;
  }

  /** @internal */
  protected emit<E extends keyof Events>(event: E, ...args: Parameters<Events[E]>): void {
    const set = this.listeners.get(event);
    if (!set) {
      // Nobody has ever listened to this event: keep it if replaying.
      if (this.missed) {
        const list = this.missed.get(event) ?? [];
        list.push(args);
        this.missed.set(event, list);
      }
      return;
    }
    for (const handler of Array.from(set)) this.call(event, handler, args);
  }

  private call(event: keyof Events, handler: Listener, args: unknown[]): void {
    try {
      handler(...args);
    } catch (e) {
      console.error(`PrintBridge: "${String(event)}" handler threw:`, e);
    }
  }
}
