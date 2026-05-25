# Tradovate API Integration Setup Guide

This guide explains how to connect your SleepingLucid quantitative trading platform to your Tradovate (or Lucid Trading Prop Firm) account for live data ingestion and execution.

## Prerequisites

1. An active Tradovate or prop firm account (e.g., Topstep, Lucid Trading).
2. API access enabled.
   - For demo accounts, you usually need to purchase an API add-on for a few dollars.
   - You must generate a unique `CID` and `SECRET` under the Application Settings in the Tradovate web interface.

## Step 1: Update Environment Variables

Copy the `.env.example` file to `.env` if you haven't already:

```bash
cp .env.example .env
```

Open `.env` and fill in the following details:

```env
# Your Tradovate or prop-firm dashboard credentials
TRADOVATE_USERNAME=your_username
TRADOVATE_PASSWORD=your_password

# Your API Application ID (can be arbitrary if using personal API, e.g. "SleepingLucid")
TRADOVATE_APP_ID=SleepingLucid
TRADOVATE_VERSION=1

# Generate these in Tradovate Web -> Settings -> API Access
TRADOVATE_CID=your_client_id
TRADOVATE_SECRET=your_client_secret

# Use 'demo' for paper trading / evaluation, or 'live' for real capital
TRADOVATE_ENV=demo

# A unique UUID for your machine to persist sessions
TRADOVATE_DEVICE_ID=some-unique-uuid-here
```

## Step 2: Testing the Connection

Start the dashboard server:

```bash
cargo run -p dashboard
```

1. Open your browser to `http://localhost:8080`.
2. Navigate to the **⚡ Live Execution** tab.
3. Select your Environment (Demo or Live) from the dropdown.
4. Click **Connect to Tradovate**.

The Diagnostic Logs should print `[SUCCESS] Authenticated successfully`.

## Step 3: Mock Testing before Live Execution

To avoid blowing your prop-firm evaluation on an unverified strategy, you should always run a **Tradovate Mock Test** first.

1. Navigate to the **🧪 Tradovate Mock** tab.
2. Select your dataset (e.g., `es_futures_20260515.csv`).
3. Click **Run Mock Test**. 
4. This engine runs your strategy parameters through the *exact same* OMS execution proxy that the live environment uses, ensuring that slippage, margin checks, and prop-firm drawdown rules are validated locally before touching the live server.

## Step 4: AI Agent Orchestration

You can use an AI agent (via the MCP protocol) to automatically connect, test, and manage your live Tradovate execution.

The MCP server exposes the following tools:
- `tradovate_connect`: Automatically signs in using `.env` credentials.
- `tradovate_mock_test`: Sweeps the latest strategy through the mock proxy.
- `tradovate_flatten`: Panic button to close all open trades globally.

To run the MCP server:
```bash
node mcp-server/index.js
```
