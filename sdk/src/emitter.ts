// eslint-disable-next-line @typescript-eslint/no-explicit-any
type Listener = (...args: any[]) => void;

/** Minimal typed event emitter. A throwing listener never breaks the others. */
export class Emitter<Events extends { [K in keyof Events]: Listener }> {
  private listeners = new Map<keyof Events, Set<Listener>>();

  on<E extends keyof Events>(event: E, handler: Events[E]): this {
    let set = this.listeners.get(event);
    if (!set) {
      set = new Set();
      this.listeners.set(event, set);
    }
    set.add(handler);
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
    if (!set) return;
    for (const handler of Array.from(set)) {
      try {
        handler(...args);
      } catch (e) {
        console.error(`PrintBridge: "${String(event)}" handler threw:`, e);
      }
    }
  }
}
