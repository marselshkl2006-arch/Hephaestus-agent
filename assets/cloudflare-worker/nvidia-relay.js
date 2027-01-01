// Cloudflare Worker-релей для NVIDIA NIM (Hephaestus-agent-rs).
// Деплой: Workers & Pages -> Create Worker -> вставить код -> Deploy.
// В Settings -> Variables and Secrets добавить Secret:
//   NVIDIA_KEY = nvapi-...   (ключ NVIDIA остаётся ТОЛЬКО на сервере)
//
// Клиент ходит на https://<worker>.workers.dev (POST /v1/chat/completions),
// агент резолвит IP воркера через Google DoH и пиннит его в reqwest,
// поэтому блокировка DNS зоны workers.dev российскими провайдерами не мешает.
export default {
  async fetch(request, env) {
    if (request.method === 'OPTIONS') {
      return new Response(null, {
        headers: {
          'Access-Control-Allow-Origin': '*',
          'Access-Control-Allow-Methods': 'GET, POST, OPTIONS',
          'Access-Control-Allow-Headers': 'Content-Type, Authorization',
        },
      });
    }
    const baseHost = 'https://' + ['integrate', 'api', 'nvidia', 'com'].join('.');
    const authHeader = `Bearer ${env.NVIDIA_KEY}`;
    if (request.method === 'GET') {
      const mResp = await fetch(`${baseHost}/v1/models`, {
        headers: { 'Authorization': authHeader, 'Accept': 'application/json' },
      });
      return new Response(await mResp.text(), {
        status: mResp.status,
        headers: { 'Content-Type': 'application/json', 'Access-Control-Allow-Origin': '*' },
      });
    }
    if (request.method === 'POST') {
      const body = await request.text();
      const nvidiaResponse = await fetch(`${baseHost}/v1/chat/completions`, {
        method: 'POST',
        headers: { 'Authorization': authHeader, 'Content-Type': 'application/json', 'Accept': 'application/json' },
        body: body,
      });
      return new Response(await nvidiaResponse.text(), {
        status: nvidiaResponse.status,
        headers: { 'Content-Type': 'application/json', 'Access-Control-Allow-Origin': '*' },
      });
    }
    return new Response('Method Not Allowed', { status: 405 });
  },
};
