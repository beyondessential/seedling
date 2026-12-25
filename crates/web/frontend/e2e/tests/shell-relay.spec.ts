// A shell's output reaches the browser on streams the web interface opens,
// which no page test exercises: this speaks to the endpoint directly, over the
// browser's own WebTransport.
//
// spec: WEB#shell-relay

import { expect, test } from "../test-fixtures";

test("a shell's output streams arrive prefixed with their stream IDs", async ({ page, stack }) => {
  test.setTimeout(20_000);
  await page.goto(stack.baseUrl);
  const { handshake, prefixes, exit } = await page.evaluate(async () => {
    const connected = await fetch("/connect", {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: "{}",
    });
    const { wt_url, cert_hashes } = (await connected.json()) as {
      wt_url: string;
      cert_hashes: string[];
    };
    const wt = new WebTransport(wt_url, {
      serverCertificateHashes: cert_hashes.map((hash) => ({
        algorithm: "sha-256",
        value: Uint8Array.from(hash.match(/../g)!, (byte) => parseInt(byte, 16)),
      })),
    });
    await wt.ready;

    const send = async (method: string, params: object) => {
      const { readable, writable } = await wt.createBidirectionalStream();
      const writer = writable.getWriter();
      await writer.write(new TextEncoder().encode(`${JSON.stringify({ method, params })}\n`));
      return { readable, writer };
    };
    const call = async (method: string, params: object) => {
      const { readable, writer } = await send(method, params);
      await writer.close();
      await new Response(readable).text();
    };
    await call("/apps/create", {
      app: "relayed",
      script: `
        let tools = app.job("tools").image("docker.io/library/busybox:1.37").command("sh");
        app.on_shell("tools", |rt, shell, p| { shell.attach(tools); });
      `,
    });
    await call("/apps/install", { app: "relayed" });
    const open = async () => {
      const { readable } = await send("/shells/start", {
        app: "relayed",
        name: "tools",
        rows: 24,
        cols: 80,
      });
      const answer = readable.pipeThrough(new TextDecoderStream()).getReader();
      let text = "";
      for (;;) {
        const { value, done } = await answer.read();
        text += value ?? "";
        const end = text.indexOf("\n");
        if (end >= 0 || done) {
          const line = end >= 0 ? text.slice(0, end) : text;
          const handshake = JSON.parse(line) as {
            result?: { stdout_stream_id: number; stderr_stream_id: number };
            error?: { code: string };
          };
          return { answer, handshake, exit: text.slice(line.length + 1) };
        }
      }
    };
    let { answer, handshake, exit } = await open();
    while (handshake.error?.code === "not_installed") {
      await new Promise((resolve) => setTimeout(resolve, 100));
      ({ answer, handshake, exit } = await open());
    }
    if (!handshake.result) return { handshake, prefixes: [], exit };

    const prefixes: number[] = [];
    const streams = wt.incomingUnidirectionalStreams.getReader();
    for (let i = 0; i < 2; i++) {
      const { value: stream } = await streams.read();
      const output = new Uint8Array(await new Response(stream).arrayBuffer());
      prefixes.push(Number(new DataView(output.buffer).getBigUint64(0)));
    }

    for (;;) {
      const { value, done } = await answer.read();
      if (done) break;
      exit += value;
    }
    wt.close();
    return { handshake, prefixes, exit };
  });

  expect(handshake.error).toBeUndefined();
  const { stdout_stream_id, stderr_stream_id } = handshake.result!;
  expect(prefixes.toSorted()).toEqual([stdout_stream_id, stderr_stream_id].toSorted());
  expect(JSON.parse(exit)).toHaveProperty("exit_code");
});
