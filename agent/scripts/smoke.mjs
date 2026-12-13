// Connects to a running agent as a web page at the given origin would, and
// asks for the printer list. Exits non-zero if the agent turns it away.
const origin = process.argv[2];
const deadline = Date.now() + 30_000;

function attempt() {
  return new Promise((resolve, reject) => {
    const socket = new WebSocket('ws://127.0.0.1:9718', { headers: { origin } });
    socket.onerror = () => reject(new Error(`refused for ${origin}`));
    socket.onmessage = event => {
      const message = JSON.parse(event.data);
      if (message.type === 'welcome') {
        socket.send(JSON.stringify({ type: 'getPrinters', id: 'smoke' }));
      } else if (message.id === 'smoke') {
        socket.close();
        if (message.type === 'printers') resolve(message.printers);
        else reject(new Error(message.message));
      }
    };
  });
}

for (;;) {
  try {
    const printers = await attempt();
    console.log(`Connected as ${origin}; printers:`, printers.map(p => p.name));
    process.exit(0);
  } catch (error) {
    if (Date.now() > deadline) {
      console.error(error.message);
      process.exit(1);
    }
    await new Promise(r => setTimeout(r, 1000));
  }
}
