#!/usr/bin/env node
/**
 * SleepingLucid MCP Server
 *
 * Exposes the trading platform's compound API endpoints as MCP tools
 * so any AI agent (Windsurf, Claude Desktop, etc.) can orchestrate
 * complex trading queries in a single tool call.
 *
 * Protocol: stdio (launched by the IDE as a child process)
 * Backend:  Talks to the dashboard HTTP server at DASHBOARD_URL (default http://127.0.0.1:8080)
 */

import { McpServer } from "@modelcontextprotocol/sdk/server/mcp.js";
import { StdioServerTransport } from "@modelcontextprotocol/sdk/server/stdio.js";
import { z } from "zod";

const DASHBOARD_URL = process.env.SLEEPINGLUCID_URL || "http://127.0.0.1:8080";

async function fetchJSON(path) {
  const url = `${DASHBOARD_URL}${path}`;
  const res = await fetch(url, { signal: AbortSignal.timeout(120_000) });
  if (!res.ok) throw new Error(`HTTP ${res.status} from ${url}`);
  return res.json();
}

// ── Create MCP server ──────────────────────────────────────────────
const server = new McpServer({
  name: "sleepinglucid",
  version: "1.0.0",
});

// ── Tool: capabilities ─────────────────────────────────────────────
server.tool(
  "trading_capabilities",
  "Discover what data, models, and tools are available on the SleepingLucid trading platform. Returns available CSV datasets, best model params, live execution status, and a list of callable tools with their parameters.",
  {},
  async () => {
    try {
      const data = await fetchJSON("/api/agent/capabilities");
      return { content: [{ type: "text", text: JSON.stringify(data, null, 2) }] };
    } catch (e) {
      return { content: [{ type: "text", text: `Error: ${e.message}. Is the dashboard server running at ${DASHBOARD_URL}?` }], isError: true };
    }
  }
);

// ── Tool: backtest_matrix ──────────────────────────────────────────
server.tool(
  "backtest_matrix",
  "Run the trading model across ALL available contracts and multiple confidence thresholds in a single call. Returns a full performance matrix: per-contract PnL, fills, drawdown, rolling-window pass rates, and overall summary by confidence level. This is the primary tool for answering questions like 'what are the returns at different confidence levels across contracts?'",
  {
    fast: z.number().int().min(2).default(14).describe("Fast MA period"),
    slow: z.number().int().min(5).default(35).describe("Slow MA period"),
    confidences: z.string().default("0.30,0.42,0.50,0.60,0.70,0.80").describe("Comma-separated confidence thresholds to test"),
    timeframe: z.number().int().min(1).default(1).describe("Bar aggregation in minutes"),
    cash: z.number().default(50000).describe("Starting capital in USD"),
  },
  async ({ fast, slow, confidences, timeframe, cash }) => {
    try {
      const params = `fast=${fast}&slow=${slow}&confidences=${encodeURIComponent(confidences)}&timeframe=${timeframe}&cash=${cash}`;
      const data = await fetchJSON(`/api/agent/backtest-matrix?${params}`);
      return { content: [{ type: "text", text: JSON.stringify(data, null, 2) }] };
    } catch (e) {
      return { content: [{ type: "text", text: `Error: ${e.message}` }], isError: true };
    }
  }
);

// ── Tool: live_summary ─────────────────────────────────────────────
server.tool(
  "live_summary",
  "Get the full live paper-execution state: current position, daily PnL, total PnL, equity, max drawdown, unrealized PnL, model params, confidence-threshold simulations, and today's fill log.",
  {},
  async () => {
    try {
      const data = await fetchJSON("/api/agent/live-summary");
      return { content: [{ type: "text", text: JSON.stringify(data, null, 2) }] };
    } catch (e) {
      return { content: [{ type: "text", text: `Error: ${e.message}` }], isError: true };
    }
  }
);

// ── Tool: start_live ───────────────────────────────────────────────
server.tool(
  "start_live_execution",
  "Start live paper execution of the free model with specified params. Sends Discord webhook notifications on every fill including daily PnL and confidence-threshold breakdown.",
  {
    symbol: z.string().default("ES").describe("Trading symbol (ES, NQ, CL)"),
    fast: z.number().int().default(14).describe("Fast MA period"),
    slow: z.number().int().default(35).describe("Slow MA period"),
    confidence: z.number().default(0.42).describe("Confidence threshold"),
    qty: z.number().int().default(1).describe("Number of contracts"),
    cash: z.number().default(50000).describe("Starting capital"),
    webhook_url: z.string().optional().describe("Discord webhook URL for notifications"),
  },
  async ({ symbol, fast, slow, confidence, qty, cash, webhook_url }) => {
    try {
      let params = `symbol=${symbol}&fast=${fast}&slow=${slow}&confidence=${confidence}&qty=${qty}&cash=${cash}`;
      if (webhook_url) params += `&webhook_url=${encodeURIComponent(webhook_url)}`;
      const data = await fetchJSON(`/api/live/start?${params}`);
      return { content: [{ type: "text", text: JSON.stringify(data, null, 2) }] };
    } catch (e) {
      return { content: [{ type: "text", text: `Error: ${e.message}` }], isError: true };
    }
  }
);

// ── Tool: stop_live ────────────────────────────────────────────────
server.tool(
  "stop_live_execution",
  "Stop the currently running live paper execution engine.",
  {},
  async () => {
    try {
      const data = await fetchJSON("/api/live/stop");
      return { content: [{ type: "text", text: JSON.stringify(data, null, 2) }] };
    } catch (e) {
      return { content: [{ type: "text", text: `Error: ${e.message}` }], isError: true };
    }
  }
);

// ── Tool: single_backtest ──────────────────────────────────────────
server.tool(
  "single_backtest",
  "Run a rolling-window batch robustness test for a specific parameter set across all available CSV data. Returns per-window results with PnL, fills, and pass rate.",
  {
    fast: z.number().int().default(14).describe("Fast MA period"),
    slow: z.number().int().default(35).describe("Slow MA period"),
    confidence: z.number().default(0.42).describe("Confidence threshold"),
    timeframe: z.number().int().default(1).describe("Bar aggregation in minutes"),
    cash: z.number().default(50000).describe("Starting capital"),
  },
  async ({ fast, slow, confidence, timeframe, cash }) => {
    try {
      const params = `fast=${fast}&slow=${slow}&confidence=${confidence}&timeframe=${timeframe}&cash=${cash}`;
      const data = await fetchJSON(`/api/batch-test?${params}`);
      return { content: [{ type: "text", text: JSON.stringify(data, null, 2) }] };
    } catch (e) {
      return { content: [{ type: "text", text: `Error: ${e.message}` }], isError: true };
    }
  }
);

// ── Tool: tradovate_connect ─────────────────────────────────────────
server.tool(
  "tradovate_connect",
  "Connect to the Tradovate API (demo or live environment).",
  {
    env: z.string().default("demo").describe("Environment to connect to: 'demo' or 'live'"),
  },
  async ({ env }) => {
    try {
      const data = await fetchJSON(`/api/tradovate/connect?env=${env}`);
      return { content: [{ type: "text", text: JSON.stringify(data, null, 2) }] };
    } catch (e) {
      return { content: [{ type: "text", text: `Error: ${e.message}` }], isError: true };
    }
  }
);

// ── Tool: tradovate_flatten ─────────────────────────────────────────
server.tool(
  "tradovate_flatten",
  "Flatten all open positions on the active Tradovate connection.",
  {},
  async () => {
    try {
      const data = await fetchJSON("/api/tradovate/flatten");
      return { content: [{ type: "text", text: JSON.stringify(data, null, 2) }] };
    } catch (e) {
      return { content: [{ type: "text", text: `Error: ${e.message}` }], isError: true };
    }
  }
);

// ── Tool: tradovate_mock_test ───────────────────────────────────────
server.tool(
  "tradovate_mock_test",
  "Run a simulated mock backtest using Tradovate's execution proxy for validation before live deployment.",
  {
    symbol: z.string().default("es_futures_20260515.csv").describe("Symbol or CSV to test"),
    fast: z.number().int().default(14).describe("Fast MA period"),
    slow: z.number().int().default(35).describe("Slow MA period"),
    cash: z.number().default(50000).describe("Starting capital in USD"),
  },
  async ({ symbol, fast, slow, cash }) => {
    try {
      const params = `symbol=${symbol}&fast=${fast}&slow=${slow}&cash=${cash}`;
      const data = await fetchJSON(`/api/tradovate/mock-test?${params}`);
      return { content: [{ type: "text", text: JSON.stringify(data, null, 2) }] };
    } catch (e) {
      return { content: [{ type: "text", text: `Error: ${e.message}` }], isError: true };
    }
  }
);

// ── Resource: available data ───────────────────────────────────────
server.resource(
  "trading-data",
  "sleepinglucid://data",
  async (uri) => {
    try {
      const caps = await fetchJSON("/api/agent/capabilities");
      return {
        contents: [{
          uri: uri.href,
          mimeType: "application/json",
          text: JSON.stringify(caps.available_data, null, 2),
        }],
      };
    } catch (e) {
      return { contents: [{ uri: uri.href, mimeType: "text/plain", text: `Error: ${e.message}` }] };
    }
  }
);

// ── Launch ─────────────────────────────────────────────────────────
async function main() {
  const transport = new StdioServerTransport();
  await server.connect(transport);
  console.error("SleepingLucid MCP server running on stdio");
}

main().catch((e) => {
  console.error("Fatal:", e);
  process.exit(1);
});
