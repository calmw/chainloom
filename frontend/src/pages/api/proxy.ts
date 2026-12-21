// SPDX-License-Identifier: LicenseRef-Blockscout

import { pick, pickBy } from 'es-toolkit';
import type { NextApiRequest, NextApiResponse } from 'next';

import fetchFactory from 'src/server/utils/fetchProxy';
import getAllowedApiOrigins from 'src/server/utils/getAllowedApiOrigins';

import isNeedProxy from 'src/api/utils/is-need-proxy';

import appConfig from 'src/config';

const handler = async(nextReq: NextApiRequest, nextRes: NextApiResponse) => {

  if (!isNeedProxy()) {
    nextRes.status(404).json({ error: 'Not found' });
    return;
  }

  if (!nextReq.url) {
    nextRes.status(500).json({ error: 'No url provided' });
    return;
  }

  const url = new URL(
    nextReq.url.replace(/^\/node-api\/proxy/, ''),
    nextReq.headers['x-endpoint']?.toString() || appConfig.apis.core?.endpoint,
  );

  // Guard against server-side request forgery: the target host comes from the
  // user-controlled "x-endpoint" header (or a protocol-relative path), so only
  // forward to origins that are present in the server-side configuration.
  if (!getAllowedApiOrigins().has(url.origin)) {
    nextRes.status(403).json({ error: 'Requested endpoint is not allowed' });
    return;
  }

  let apiRes;
  try {
    apiRes = await fetchFactory(nextReq)(
      proxyUpstreamUrl(url),
      pickBy(pick(nextReq, [ 'body', 'method' ]), Boolean),
    );
  } catch {
    nextRes.status(502).json({ error: 'Upstream request failed' });
    return;
  }

  // proxy some headers from API
  const HEADERS_TO_PROXY = [
    'x-request-id',
    'content-type',
    'bypass-429-option',
    'x-ratelimit-limit',
    'x-ratelimit-remaining',
    'x-ratelimit-reset',
    'api-v2-temp-token',
    'api-v2-temp-token-ttl',
  ];

  HEADERS_TO_PROXY.forEach((header) => {
    const value = apiRes.headers.get(header);
    value && nextRes.setHeader(header, value);
  });

  const setCookie = apiRes.headers.raw()['set-cookie'];
  setCookie?.forEach((value) => {
    nextRes.appendHeader('set-cookie', value);
  });

  nextRes.status(apiRes.status).send(apiRes.body);
};

// The browser and the published Stats port use STATS_API_HOST. Inside Compose the
// Next.js server shares the API network namespace, where that host port is closed.
// STATS_INTERNAL_URL is the address this server can actually reach.
function statsProxyUrl(url: URL): string {
  const statsHost = process.env.NEXT_PUBLIC_STATS_API_HOST || appConfig.apis.stats?.endpoint;
  return rewritePublicOrigin(url, statsHost, process.env.STATS_INTERNAL_URL);
}

function publicCoreApiOrigin(): string | undefined {
  const { NEXT_PUBLIC_API_PROTOCOL, NEXT_PUBLIC_API_HOST, NEXT_PUBLIC_API_PORT } = process.env;
  if (NEXT_PUBLIC_API_PROTOCOL && NEXT_PUBLIC_API_HOST && NEXT_PUBLIC_API_PORT) {
    return `${ NEXT_PUBLIC_API_PROTOCOL }://${ NEXT_PUBLIC_API_HOST }:${ NEXT_PUBLIC_API_PORT }`;
  }
  return appConfig.apis.core?.endpoint;
}

function rewritePublicOrigin(url: URL, publicBase: string | undefined, internalBase: string | undefined): string {
  if (!internalBase || !publicBase) {
    return url.toString();
  }
  try {
    const publicOrigin = new URL(publicBase).origin;
    if (url.origin !== publicOrigin) {
      return url.toString();
    }
    return new URL(`${ url.pathname }${ url.search }`, internalBase).toString();
  } catch {
    return url.toString();
  }
}

// Browser uses localhost (published ports). The Next.js server in Compose reaches api/stats by service name.
function proxyUpstreamUrl(url: URL): string {
  const afterCore = rewritePublicOrigin(url, publicCoreApiOrigin(), process.env.API_INTERNAL_URL);
  return statsProxyUrl(new URL(afterCore));
}

export default handler;

export const config = {
  api: {
    bodyParser: {
      sizeLimit: '100mb',
    },
  },
};
