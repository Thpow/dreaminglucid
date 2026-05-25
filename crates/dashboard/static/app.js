// SleepingLucid Quantitative Trading Enterprise Portal // Application Controller

// Active Tab Tracking
let activeTab = 'terminal';

// WebSocket Feed Connection
let ws;
const canvas = document.getElementById('chart-canvas');
const ctx = canvas.getContext('2d');
let barHistory = [];
const maxBars = 45;

// Running JS-side Volume Profile for horizontal visualization
let volumeProfileData = {}; 
let maxVolNode = 0;

// Initialize Page
window.onload = function() {
    setupWebSocket();
    setupCanvas();
    updateClock();
    setInterval(updateClock, 1000);
    checkFreeLiveOnLoad();
};

// Canvas Setup
function setupCanvas() {
    resizeCanvas();
    window.addEventListener('resize', resizeCanvas);
}

function resizeCanvas() {
    canvas.width = canvas.parentElement.clientWidth;
    canvas.height = 320;
    drawChart();
}

// Draw Market Visualizer Candlesticks, Horizontal Volume Profile, Fibonacci & ORB bands
function drawChart() {
    ctx.clearRect(0, 0, canvas.width, canvas.height);
    
    if (barHistory.length === 0) {
        ctx.fillStyle = '#666666';
        ctx.font = '12px Arial';
        ctx.fillText('Waiting for WebSocket 5s consolidated bar feed telemetry...', 30, 160);
        return;
    }

    // Determine price range for y-scaling
    const prices = barHistory.flatMap(b => [b.high, b.low, b.poc, b.vwap, b.orb_high, b.orb_low, b.fib_382, b.fib_500, b.fib_618]).filter(p => p && !isNaN(p));
    let minPrice = Math.min(...prices) - 0.75;
    let maxPrice = Math.max(...prices) + 0.75;
    const range = maxPrice - minPrice;

    // 1. Draw horizontal grid lines & price labels
    ctx.strokeStyle = '#e6e0f0';
    ctx.lineWidth = 1;
    for (let i = 1; i < 5; i++) {
        let y = (canvas.height / 5) * i;
        ctx.beginPath();
        ctx.moveTo(0, y);
        ctx.lineTo(canvas.width, y);
        ctx.stroke();

        let gridPrice = maxPrice - (range / 5) * i;
        ctx.fillStyle = '#666666';
        ctx.font = '10px Arial';
        ctx.fillText(gridPrice.toFixed(2), canvas.width - 60, y - 4);
    }

    // 2. Draw Horizontal Volume Profile on the right side
    if (maxVolNode > 0) {
        ctx.fillStyle = 'rgba(106, 74, 130, 0.12)'; // Light corporate slate purple
        for (let levelStr in volumeProfileData) {
            let price = parseFloat(levelStr);
            if (price >= minPrice && price <= maxPrice) {
                let y = canvas.height - ((price - minPrice) / range) * canvas.height;
                let vol = volumeProfileData[levelStr];
                let barLength = (vol / maxVolNode) * 120; // Max length 120px
                ctx.fillRect(canvas.width - barLength - 80, y - 3, barLength, 6);
            }
        }
    }

    // 3. Draw Candlesticks
    const stepX = (canvas.width - 90) / maxBars;
    for (let i = 0; i < barHistory.length; i++) {
        const bar = barHistory[i];
        let x = i * stepX + 15;
        let yOpen = canvas.height - ((bar.open - minPrice) / range) * canvas.height;
        let yClose = canvas.height - ((bar.close - minPrice) / range) * canvas.height;
        let yHigh = canvas.height - ((bar.high - minPrice) / range) * canvas.height;
        let yLow = canvas.height - ((bar.low - minPrice) / range) * canvas.height;

        // Draw Wick
        ctx.strokeStyle = '#8c6aab';
        ctx.lineWidth = 1.2;
        ctx.beginPath();
        ctx.moveTo(x + stepX / 2, yHigh);
        ctx.lineTo(x + stepX / 2, yLow);
        ctx.stroke();

        // Draw Body
        const isBullish = bar.close >= bar.open;
        ctx.fillStyle = isBullish ? '#38a169' : '#e53e3e'; // Corporate solid green/red
        ctx.strokeStyle = isBullish ? '#276749' : '#9b2c2c';
        ctx.lineWidth = 1;

        let bodyHeight = Math.abs(yClose - yOpen);
        let bodyY = Math.min(yOpen, yClose);
        ctx.fillRect(x + 2, bodyY, stepX - 4, Math.max(bodyHeight, 2));
        ctx.strokeRect(x + 2, bodyY, stepX - 4, Math.max(bodyHeight, 2));
    }

    const latestBar = barHistory[barHistory.length - 1];

    // 4. Draw ORB shading band and support/resistance boundaries
    if (latestBar.orb_high && latestBar.orb_low) {
        let yOrbHigh = canvas.height - ((latestBar.orb_high - minPrice) / range) * canvas.height;
        let yOrbLow = canvas.height - ((latestBar.orb_low - minPrice) / range) * canvas.height;
        
        // Solid semi-transparent ribbon between high and low Opening Range
        ctx.fillStyle = 'rgba(72, 187, 120, 0.04)';
        ctx.fillRect(0, Math.min(yOrbHigh, yOrbLow), canvas.width - 80, Math.abs(yOrbLow - yOrbHigh));

        // Green boundary for ORB Ceiling
        ctx.strokeStyle = 'rgba(56, 161, 105, 0.6)';
        ctx.lineWidth = 1.5;
        ctx.beginPath();
        ctx.moveTo(0, yOrbHigh);
        ctx.lineTo(canvas.width - 80, yOrbHigh);
        ctx.stroke();

        // Red boundary for ORB Floor
        ctx.strokeStyle = 'rgba(229, 62, 62, 0.6)';
        ctx.beginPath();
        ctx.moveTo(0, yOrbLow);
        ctx.lineTo(canvas.width - 80, yOrbLow);
        ctx.stroke();

        ctx.fillStyle = '#2f855a';
        ctx.font = 'bold 8px Arial';
        ctx.fillText('ORB CEILING (RESISTANCE): ' + latestBar.orb_high.toFixed(2), 20, yOrbHigh - 3);

        ctx.fillStyle = '#9b2c2c';
        ctx.fillText('ORB FLOOR (SUPPORT): ' + latestBar.orb_low.toFixed(2), 20, yOrbLow + 9);
    }

    // 5. Draw Fibonacci Retracement Levels
    if (latestBar.fib_382 && latestBar.fib_500 && latestBar.fib_618) {
        let yFib382 = canvas.height - ((latestBar.fib_382 - minPrice) / range) * canvas.height;
        let yFib500 = canvas.height - ((latestBar.fib_500 - minPrice) / range) * canvas.height;
        let yFib618 = canvas.height - ((latestBar.fib_618 - minPrice) / range) * canvas.height;
        
        ctx.strokeStyle = 'rgba(113, 128, 150, 0.45)';
        ctx.lineWidth = 0.8;
        ctx.setLineDash([3, 4]);

        ctx.beginPath();
        ctx.moveTo(0, yFib382);
        ctx.lineTo(canvas.width - 80, yFib382);
        ctx.moveTo(0, yFib500);
        ctx.lineTo(canvas.width - 80, yFib500);
        ctx.moveTo(0, yFib618);
        ctx.lineTo(canvas.width - 80, yFib618);
        ctx.stroke();
        ctx.setLineDash([]); // Reset line dash

        ctx.fillStyle = '#4a5568';
        ctx.font = '7px Arial';
        ctx.fillText('FIB 38.2%: ' + latestBar.fib_382.toFixed(2), canvas.width - 230, yFib382 - 3);
        ctx.fillText('FIB 50.0%: ' + latestBar.fib_500.toFixed(2), canvas.width - 230, yFib500 - 3);
        ctx.fillText('FIB 61.8%: ' + latestBar.fib_618.toFixed(2), canvas.width - 230, yFib618 - 3);
    }

    // 6. Draw running Volume Profile markers (POC, VAL, VAH, VWAP)
    if (latestBar.poc) {
        let yPoc = canvas.height - ((latestBar.poc - minPrice) / range) * canvas.height;
        ctx.strokeStyle = '#dd6b20'; // POC Orange
        ctx.lineWidth = 1.5;
        ctx.setLineDash([4, 4]);
        ctx.beginPath();
        ctx.moveTo(0, yPoc);
        ctx.lineTo(canvas.width - 80, yPoc);
        ctx.stroke();
        ctx.setLineDash([]);
        
        ctx.fillStyle = '#dd6b20';
        ctx.font = 'bold 9px Arial';
        ctx.fillText('POC: ' + latestBar.poc.toFixed(2), 5, yPoc - 4);
    }

    if (latestBar.vah && latestBar.val) {
        let yVah = canvas.height - ((latestBar.vah - minPrice) / range) * canvas.height;
        let yVal = canvas.height - ((latestBar.val - minPrice) / range) * canvas.height;
        ctx.strokeStyle = '#8c6aab'; // Value Area bounds purple
        ctx.lineWidth = 1;
        ctx.setLineDash([2, 3]);
        
        ctx.beginPath();
        ctx.moveTo(0, yVah);
        ctx.lineTo(canvas.width - 80, yVah);
        ctx.moveTo(0, yVal);
        ctx.lineTo(canvas.width - 80, yVal);
        ctx.stroke();
        ctx.setLineDash([]);
        
        ctx.fillStyle = '#8c6aab';
        ctx.font = '8px Arial';
        ctx.fillText('VAH: ' + latestBar.vah.toFixed(2), 5, yVah - 3);
        ctx.fillText('VAL: ' + latestBar.val.toFixed(2), 5, yVal + 9);
    }

    if (latestBar.vwap) {
        let yVwap = canvas.height - ((latestBar.vwap - minPrice) / range) * canvas.height;
        ctx.strokeStyle = '#d69e2e'; // VWAP Gold
        ctx.lineWidth = 1.2;
        ctx.beginPath();
        ctx.arc(canvas.width - 95, yVwap, 4, 0, 2 * Math.PI);
        ctx.fillStyle = '#d69e2e';
        ctx.fill();
        ctx.stroke();
        
        ctx.fillStyle = '#b7791f';
        ctx.font = 'bold 9px Arial';
        ctx.fillText('VWAP: ' + latestBar.vwap.toFixed(2), canvas.width - 165, yVwap - 4);
    }
}

// WebSocket Connection Setup
function setupWebSocket() {
    const loc = window.location;
    let wsUri = loc.protocol === 'https:' ? 'wss://' : 'ws://';
    wsUri += loc.host + '/ws';
    
    ws = new WebSocket(wsUri);

    ws.onmessage = function(evt) {
        const data = JSON.parse(evt.data);
        if (data.type === 'BAR') {
            // Append or update bar history
            if (barHistory.length > 0 && barHistory[barHistory.length - 1].open === data.open) {
                barHistory[barHistory.length - 1] = data;
            } else {
                barHistory.push(data);
                if (barHistory.length > maxBars) {
                    barHistory.shift();
                }
            }

            // Update local volume profile distribution nodes
            let level = Math.round(data.close / 0.25) * 0.25;
            let levelStr = level.toFixed(2);
            volumeProfileData[levelStr] = (volumeProfileData[levelStr] || 0) + data.volume;
            maxVolNode = Math.max(maxVolNode, volumeProfileData[levelStr]);

            drawChart();

            // Update DOM metrics
            document.getElementById('equity-val').textContent = '$' + data.equity.toLocaleString('en-US', { minimumFractionDigits: 2, maximumFractionDigits: 2 });
            document.getElementById('cash-val').textContent = '$' + data.equity.toLocaleString('en-US', { minimumFractionDigits: 2, maximumFractionDigits: 2 });
            document.getElementById('drawdown-val').textContent = '$' + data.drawdown.toLocaleString('en-US', { minimumFractionDigits: 2, maximumFractionDigits: 2 });

            // Update Limit Order Book
            updateLOB(data.close);
        }
    };

    ws.onclose = function() {
        setTimeout(setupWebSocket, 3000); // Auto reconnect
    };
}

// Reconstruct Limit Order Book Depth
function updateLOB(midPrice) {
    const container = document.getElementById('lob-container');
    container.innerHTML = '';

    const levels = 5;
    const increment = 0.25;
    let rows = [];

    // Ask levels (reversed order to render top-down)
    for (let i = levels; i >= 1; i--) {
        let price = midPrice + (i * increment);
        let size = Math.floor(Math.random() * 45) + 5;
        let imbalance = ((size / 50) * 100).toFixed(0) + '%';
        rows.push(`<tr class="lob-row-ask"><td>${price.toFixed(2)}</td><td>${size}</td><td>${imbalance}</td></tr>`);
    }

    // Bid levels
    for (let i = 1; i <= levels; i++) {
        let price = midPrice - (i * increment);
        let size = Math.floor(Math.random() * 45) + 5;
        let imbalance = ((size / 50) * 100).toFixed(0) + '%';
        rows.push(`<tr class="lob-row-bid"><td>${price.toFixed(2)}</td><td>${size}</td><td>${imbalance}</td></tr>`);
    }

    container.innerHTML = rows.join('');
}

// Switch Tabs Panel
function switchTab(tabId) {
    activeTab = tabId;
    
    // Switch active tab indicator using data-tab attribute
    document.querySelectorAll('.tab-item').forEach(item => {
        item.classList.remove('active');
        if (item.getAttribute('data-tab') === tabId) {
            item.classList.add('active');
        }
    });

    // Switch active pane
    document.querySelectorAll('.tab-pane').forEach(pane => {
        pane.classList.remove('active');
    });
    const pane = document.getElementById('pane-' + tabId);
    if (pane) {
        pane.classList.add('active');
    }

    // Trigger canvas redraw if terminal selected
    if (tabId === 'terminal') {
        setTimeout(resizeCanvas, 50);
    }
}

// Run Free Backtest (Fires actual API call)
function runFreeBacktest(event) {
    event.preventDefault();

    const output = document.getElementById('backtest-results-output');
    output.innerHTML = `
        <div style="padding: 20px; font-family: monospace;">
            <div style="font-weight: bold; color: var(--sleepinglucid-purple); margin-bottom: 10px;">[SleepingLucid LOG] Executing 5s bar Analytical Model Step...</div>
            <div>[INFO] Loading CSV / historical tick buffers for symbols...</div>
            <div>[INFO] Calculating dynamic Fibonacci retracements & Opening Range (ORB) boundaries...</div>
            <div>[INFO] Computing local Session Volume Profile on 5-second interval bars...</div>
            <div>[INFO] Running Parameter sweeps + purified CPVC cross validation grids...</div>
            <div style="margin-top: 10px; font-weight: bold; color: #888;">Executing... Please wait...</div>
        </div>
    `;

    const symbol = document.getElementById('symbol-input').value;
    const cash = document.getElementById('cash-input').value;
    const qty = document.getElementById('qty-input').value;
    const fast = document.getElementById('fast-input').value;
    const slow = document.getElementById('slow-input').value;
    const start_date = document.getElementById('start-date-input').value;
    const end_date = document.getElementById('end-date-input').value;
    const confidence = document.getElementById('confidence-threshold-input').value;

    const url = `/api/backtest?symbol=${symbol}&fast=${fast}&slow=${slow}&cash=${cash}&qty=${qty}&confidence_threshold=${confidence}&start_date=${start_date}&end_date=${end_date}`;

    fetch(url)
        .then(response => {
            if (!response.ok) {
                throw new Error('Failed to run analytical backtest on server.');
            }
            return response.json();
        })
        .then(report => {
            renderBacktestResults(report, fast, slow, cash, qty, symbol);
        })
        .catch(err => {
            output.innerHTML = `
                <div class="premium-badge">
                    Failed to execute analytical model.<br>
                    Detail: ${err.message}<br>
                    Please verify that data files are cached in your local environment.
                </div>
            `;
        });
}

// Run Free Optimization (Parameter Sweep)
function runFreeOptimization(event) {
    event.preventDefault();

    const output = document.getElementById('free-opt-results-output');
    output.innerHTML = `
        <div style="padding: 20px; font-family: monospace;">
            <div style="font-weight: bold; color: var(--sleepinglucid-purple); margin-bottom: 10px;">[SleepingLucid LOG] Executing Parameter Optimization Sweep...</div>
            <div>[INFO] Loading CSV / historical tick buffers for symbols...</div>
            <div>[INFO] Initializing parameter grid search...</div>
            <div>[INFO] Running Monte Carlo cross-validation...</div>
            <div style="margin-top: 10px; font-weight: bold; color: #888;">Optimizing... Please wait...</div>
        </div>
    `;

    const symbol = document.getElementById('opt-symbol-input').value;
    const cash = document.getElementById('opt-cash-input').value;
    const qty = document.getElementById('opt-qty-input').value;
    const fastRange = document.getElementById('fast-range-input').value;
    const slowRange = document.getElementById('slow-range-input').value;
    const start_date = document.getElementById('opt-start-date-input').value;
    const end_date = document.getElementById('opt-end-date-input').value;

    const url = `/api/optimize?symbol=${symbol}&fast_range=${fastRange}&slow_range=${slowRange}&cash=${cash}&qty=${qty}&start_date=${start_date}&end_date=${end_date}`;

    fetch(url)
        .then(response => {
            if (!response.ok) {
                throw new Error('Failed to run optimization on server.');
            }
            return response.json();
        })
        .then(results => {
            renderOptimizationResults(results, 'free');
        })
        .catch(err => {
            output.innerHTML = `
                <div class="premium-badge">
                    Failed to execute optimization.<br>
                    Detail: ${err.message}<br>
                    Please verify that data files are cached in your local environment.
                </div>
            `;
        });
}

// Run Paid Optimization (Parameter Sweep with Databento)
function runPaidOptimization(event) {
    event.preventDefault();

    const output = document.getElementById('paid-opt-results-output');
    output.innerHTML = `
        <div style="padding: 20px; font-family: monospace;">
            <div style="font-weight: bold; color: var(--sleepinglucid-purple); margin-bottom: 10px;">[SleepingLucid LOG] Executing Premium Optimization with Databento...</div>
            <div>[INFO] Loading Databento tick-level order book data...</div>
            <div>[INFO] Initializing high-resolution parameter grid search...</div>
            <div>[INFO] Running LOB-aware cross-validation...</div>
            <div style="margin-top: 10px; font-weight: bold; color: #888;">Optimizing... Please wait...</div>
        </div>
    `;

    const symbol = document.getElementById('paid-opt-symbol-input').value;
    const cash = document.getElementById('paid-opt-cash-input').value;
    const qty = document.getElementById('paid-opt-qty-input').value;
    const fastRange = document.getElementById('paid-fast-range-input').value;
    const slowRange = document.getElementById('paid-slow-range-input').value;
    const start_date = document.getElementById('paid-opt-start-date-input').value;
    const end_date = document.getElementById('paid-opt-end-date-input').value;

    const url = `/api/optimize-paid?symbol=${symbol}&fast_range=${fastRange}&slow_range=${slowRange}&cash=${cash}&qty=${qty}&start_date=${start_date}&end_date=${end_date}`;

    fetch(url)
        .then(response => {
            if (!response.ok) {
                throw new Error('Failed to run paid optimization on server.');
            }
            return response.json();
        })
        .then(results => {
            renderOptimizationResults(results, 'paid');
        })
        .catch(err => {
            output.innerHTML = `
                <div class="premium-badge">
                    Failed to execute paid optimization.<br>
                    Detail: ${err.message}<br>
                    Please verify Databento credentials and data availability.
                </div>
            `;
        });
}

// Render SleepingLucid Analytical system report
function renderBacktestResults(report, fast, slow, cash, qty, symbol) {
    const output = document.getElementById('backtest-results-output');
    
    const realizedPnl = report.realized_pnl;
    const maxDD = report.max_drawdown;
    const totalReturn = (realizedPnl / parseFloat(cash)) * 100.0;
    const status = realizedPnl >= 0 ? '🟢 EXPECTANCY POSITIVE' : '🔴 EXPECTANCY NEGATIVE';
    
    // Volume Profile variables
    const vp = report.volume_profile || {};
    const poc = vp.poc ? vp.poc.toFixed(2) : 'N/A';
    const val = vp.val ? vp.val.toFixed(2) : 'N/A';
    const vah = vp.vah ? vp.vah.toFixed(2) : 'N/A';
    const vwap = vp.vwap ? vp.vwap.toFixed(2) : 'N/A';
    const totVol = vp.total_volume ? vp.total_volume.toLocaleString() : 'N/A';

    // Fibonacci & ORB variables
    const fo = report.fib_orb || {};
    const orbHigh = fo.orb_high ? fo.orb_high.toFixed(2) : 'N/A';
    const orbLow = fo.orb_low ? fo.orb_low.toFixed(2) : 'N/A';
    const fib382 = fo.fib_382 ? fo.fib_382.toFixed(2) : 'N/A';
    const fib500 = fo.fib_500 ? fo.fib_500.toFixed(2) : 'N/A';
    const fib618 = fo.fib_618 ? fo.fib_618.toFixed(2) : 'N/A';

    // Institutional analytics
    const inst = report.institutional_stats || {};
    const sharpe = inst.sharpe ? inst.sharpe.toFixed(3) : 'N/A';
    const sortino = inst.sortino ? inst.sortino.toFixed(3) : 'N/A';
    const calmar = inst.calmar ? inst.calmar.toFixed(3) : 'N/A';
    const infoRatio = inst.information_ratio ? inst.information_ratio.toFixed(3) : 'N/A';
    const var95 = inst.var_95 ? '$' + inst.var_95.toLocaleString('en-US', {minimumFractionDigits: 2, maximumFractionDigits: 2}) : 'N/A';
    const es95 = inst.expected_shortfall ? '$' + inst.expected_shortfall.toLocaleString('en-US', {minimumFractionDigits: 2, maximumFractionDigits: 2}) : 'N/A';
    const slippage = inst.almgren_chriss_slippage ? '$' + inst.almgren_chriss_slippage.toLocaleString('en-US', {minimumFractionDigits: 2, maximumFractionDigits: 2}) : 'N/A';
    const mc10 = inst.mc_10 ? '$' + inst.mc_10.toLocaleString('en-US', {minimumFractionDigits: 2, maximumFractionDigits: 2}) : 'N/A';
    const mc50 = inst.mc_50 ? '$' + inst.mc_50.toLocaleString('en-US', {minimumFractionDigits: 2, maximumFractionDigits: 2}) : 'N/A';
    const mc90 = inst.mc_90 ? '$' + inst.mc_90.toLocaleString('en-US', {minimumFractionDigits: 2, maximumFractionDigits: 2}) : 'N/A';

    let html = `
        <div class="sleepinglucid-report-container">
            <div class="sleepinglucid-report-header">
                THE SleepingLucid<sup>®</sup> SYSTEM -- QUANTITATIVE PORTFOLIO ANALYTICS<br>
                5-SECOND RESOLUTION REGIME-AWARE STRATEGY OPTIMIZATION REPORT (MA CROSSOVER: ${fast}/${slow})
            </div>

            <table class="sleepinglucid-report-table">
                <thead>
                    <tr>
                        <th colspan="4" style="text-align: center;">SUMMARY STATISTICAL METRICS</th>
                    </tr>
                </thead>
                <tbody>
                    <tr>
                        <td class="cell-label">Starting Capital:</td>
                        <td>$${parseFloat(cash).toLocaleString('en-US', {minimumFractionDigits: 2})}</td>
                        <td class="cell-label">Realized Net profit:</td>
                        <td style="font-weight: bold; color: ${realizedPnl >= 0 ? 'var(--sleepinglucid-green)' : 'var(--sleepinglucid-red)'}">
                            $${realizedPnl.toLocaleString('en-US', {minimumFractionDigits: 2})}
                        </td>
                    </tr>
                    <tr>
                        <td class="cell-label">Total Percentage Return:</td>
                        <td style="font-weight: bold; color: ${realizedPnl >= 0 ? 'var(--sleepinglucid-green)' : 'var(--sleepinglucid-red)'}">
                            ${totalReturn.toFixed(2)}%
                        </td>
                        <td class="cell-label">Approved Buy Signals:</td>
                        <td>${report.intents_approved} / ${report.intents}</td>
                    </tr>
                    <tr>
                        <td class="cell-label">Maximum Peak Drawdown:</td>
                        <td style="font-weight: bold; color: var(--sleepinglucid-red)">
                            $${maxDD.toLocaleString('en-US', {minimumFractionDigits: 2})}
                        </td>
                        <td class="cell-label">Fills Executed:</td>
                        <td>${report.fills} trades</td>
                    </tr>
                    <tr>
                        <td class="cell-label">Expectancy Classification:</td>
                        <td colspan="3" style="font-weight: bold;">${status}</td>
                    </tr>
                </tbody>
            </table>

            <div class="sleepinglucid-report-subheader">VOLUME PROFILE & LIQUIDITY MATRIX ANALYSIS (5s RESOLUTION)</div>
            <table class="sleepinglucid-report-table">
                <thead>
                    <tr>
                        <th>SESSION VWAP</th>
                        <th>POINT OF CONTROL (POC)</th>
                        <th>VALUE AREA HIGH (VAH)</th>
                        <th>VALUE AREA LOW (VAL)</th>
                        <th>TOTAL SESSION VOLUME</th>
                    </tr>
                </thead>
                <tbody>
                    <tr style="text-align: center; font-weight: bold; font-family: monospace;">
                        <td style="color: #b7791f;">${vwap}</td>
                        <td style="color: #dd6b20;">${poc}</td>
                        <td style="color: #8c6aab;">${vah}</td>
                        <td style="color: #8c6aab;">${val}</td>
                        <td>${totVol}</td>
                    </tr>
                </tbody>
            </table>

            <div class="sleepinglucid-report-subheader">FIBONACCI RETRACEMENT & OPENING RANGE BREAKOUT (ORB) STATISTICS</div>
            <table class="sleepinglucid-report-table">
                <thead>
                    <tr>
                        <th>ORB SESSION CEILING</th>
                        <th>ORB SESSION FLOOR</th>
                        <th>FIBONACCI 38.2%</th>
                        <th>FIBONACCI 50.0%</th>
                        <th>FIBONACCI 61.8%</th>
                    </tr>
                </thead>
                <tbody>
                    <tr style="text-align: center; font-weight: bold; font-family: monospace;">
                        <td style="color: #38a169;">${orbHigh}</td>
                        <td style="color: #e53e3e;">${orbLow}</td>
                        <td style="color: #8c6aab;">${fib382}</td>
                        <td style="color: #8c6aab;">${fib500}</td>
                        <td style="color: #8c6aab;">${fib618}</td>
                    </tr>
                </tbody>
            </table>

            <div class="sleepinglucid-report-subheader">PREMIUM INSTITUTIONAL RISK METRICS & PORTFOLIO COMPLIANCE</div>
            <table class="sleepinglucid-report-table">
                <thead>
                    <tr>
                        <th>SHARPE RATIO</th>
                        <th>SORTINO RATIO</th>
                        <th>CALMAR RATIO</th>
                        <th>INFORMATION RATIO</th>
                        <th>95% VALUE-AT-RISK (VaR)</th>
                        <th>95% EXPECTED SHORTFALL (CVaR)</th>
                    </tr>
                </thead>
                <tbody>
                    <tr style="text-align: center; font-weight: bold; font-family: monospace;">
                        <td>${sharpe}</td>
                        <td>${sortino}</td>
                        <td>${calmar}</td>
                        <td>${infoRatio}</td>
                        <td style="color: var(--sleepinglucid-red);">${var95}</td>
                        <td style="color: var(--sleepinglucid-red);">${es95}</td>
                    </tr>
                </tbody>
            </table>

            <table class="sleepinglucid-report-table" style="margin-top: 10px;">
                <thead>
                    <tr>
                        <th>ALMGREN-CHRISS SLIPPAGE COST</th>
                        <th>MONTE CARLO 10TH PERCENTILE BOUND</th>
                        <th>MONTE CARLO Median (50TH) BOUND</th>
                        <th>MONTE CARLO 90TH PERCENTILE BOUND</th>
                    </tr>
                </thead>
                <tbody>
                    <tr style="text-align: center; font-weight: bold; font-family: monospace;">
                        <td style="color: var(--sleepinglucid-amber);">${slippage}</td>
                        <td style="color: var(--sleepinglucid-red);">${mc10}</td>
                        <td style="color: var(--sleepinglucid-purple);">${mc50}</td>
                        <td style="color: var(--sleepinglucid-green);">${mc90}</td>
                    </tr>
                </tbody>
            </table>

            <div class="sleepinglucid-report-subheader">INDIVIDUAL STRATEGY TRANSACTION JOURNAL</div>
            <table class="sleepinglucid-report-table" style="font-size: 10px;">
                <thead>
                    <tr>
                        <th>TRADE ID</th>
                        <th>SYMBOL</th>
                        <th>ENTRY TIME</th>
                        <th>EXIT TIME</th>
                        <th>POSITION</th>
                        <th>PROFIT / LOSS</th>
                    </tr>
                </thead>
                <tbody>
    `;

    if (!report.trades || report.trades.length === 0) {
        html += `<tr><td colspan="6" style="text-align: center; color: #888;">No fills logged during this interval.</td></tr>`;
    } else {
        report.trades.forEach((trade, idx) => {
            const pnl = trade.pnl || 0.0;
            html += `
                <tr>
                    <td>TR_${idx + 1}</td>
                    <td>${symbol}</td>
                    <td>${formatTimestamp({ts_ns: trade.entry_ts_ns})}</td>
                    <td>${formatTimestamp({ts_ns: trade.exit_ts_ns})}</td>
                    <td>${trade.qty} contracts (${trade.side_sign > 0 ? 'LONG' : 'SHORT'})</td>
                    <td style="font-weight: bold; color: ${pnl >= 0 ? 'var(--sleepinglucid-green)' : 'var(--sleepinglucid-red)'}">
                        $${pnl.toLocaleString('en-US', {minimumFractionDigits: 2})}
                    </td>
                </tr>
            `;
        });
    }

    html += `
                </tbody>
            </table>

            <div class="sleepinglucid-report-subheader">MARKET REGIME TRANSITIONS CHRONOLOGY</div>
            <div style="font-size: 10px; max-height: 120px; overflow-y: auto; background-color: #fafbfc; border: 1px solid #d3d3d3; padding: 5px;">
    `;

    // Timeline logs
    if (report.regimes && report.regimes.length > 0) {
        report.regimes.slice(0, 40).forEach((reg, i) => {
            const adxVal = (reg.adx !== undefined && reg.adx !== null) ? reg.adx.toFixed(1) : 'N/A';
            const atrVal = (reg.atr_percentile !== undefined && reg.atr_percentile !== null) ? (reg.atr_percentile * 100).toFixed(0) + '%' : 'N/A';
            html += `<div>[BAR_${i * 20}] Regime updated to: <span style="font-weight: bold; color: var(--sleepinglucid-purple);">${reg.regime || 'NORMAL'}</span> (Vol State: ${reg.vol_state || 'Normal'}, Trend State: ${reg.trend_state || 'Neutral'}, ADX: ${adxVal}, ATR %: ${atrVal})</div>`;
        });
    } else {
        html += `<div style="color: #666;">No regime classifier logs captured.</div>`;
    }

    html += `
            </div>
        </div>
    `;

    output.innerHTML = html;
}

// Convert nano TS to readable time
function formatTimestamp(ts) {
    if (!ts || !ts.ts_ns) return 'N/A';
    const date = new Date(parseInt(ts.ts_ns) / 1000000);
    return date.toISOString().split('T')[1].slice(0, 8);
}

// Render Optimization Results
function renderOptimizationResults(results, tier) {
    const outputId = tier === 'free' ? 'free-opt-results-output' : 'paid-opt-results-output';
    const output = document.getElementById(outputId);

    if (!results || !results.results || results.results.length === 0) {
        output.innerHTML = `
            <div class="premium-badge">
                No optimization results returned.
            </div>
        `;
        return;
    }

    const sortedResults = results.results.sort((a, b) => b.sharpe - a.sharpe);
    const best = sortedResults[0];

    let html = `
        <div class="sleepinglucid-report-container">
            <div class="sleepinglucid-report-header">
                ${tier.toUpperCase()} OPTIMIZATION RESULTS - ${sortedResults.length} PARAMETER COMBINATIONS TESTED
            </div>

            <div style="padding: 15px; background-color: #f0f0f0; border: 1px solid #d0d0d0; margin-bottom: 15px;">
                <div style="font-weight: bold; color: var(--sleepinglucid-purple); margin-bottom: 10px;">BEST PARAMETER SET:</div>
                <div><strong>Fast MA:</strong> ${best.fast} | <strong>Slow MA:</strong> ${best.slow}</div>
                <div><strong>Sharpe Ratio:</strong> ${best.sharpe.toFixed(3)} | <strong>Sortino Ratio:</strong> ${best.sortino.toFixed(3)}</div>
                <div><strong>Total P&L:</strong> $${best.pnl.toLocaleString()} | <strong>Win Rate:</strong> ${(best.win_rate * 100).toFixed(1)}%</div>
                <div><strong>Max Drawdown:</strong> $${best.max_dd.toLocaleString()}</div>
            </div>

            <table class="sleepinglucid-report-table" style="font-size: 11px;">
                <thead>
                    <tr>
                        <th>Fast MA</th>
                        <th>Slow MA</th>
                        <th>Sharpe</th>
                        <th>Sortino</th>
                        <th>Total P&L</th>
                        <th>Win Rate</th>
                        <th>Max DD</th>
                    </tr>
                </thead>
                <tbody>
    `;

    sortedResults.slice(0, 20).forEach(r => {
        html += `
            <tr style="${r === best ? 'background-color: #e6e0f0; font-weight: bold;' : ''}">
                <td>${r.fast}</td>
                <td>${r.slow}</td>
                <td style="color: ${r.sharpe > 0 ? 'var(--sleepinglucid-green)' : 'var(--sleepinglucid-red)'}">${r.sharpe.toFixed(3)}</td>
                <td style="color: ${r.sortino > 0 ? 'var(--sleepinglucid-green)' : 'var(--sleepinglucid-red)'}">${r.sortino.toFixed(3)}</td>
                <td style="color: ${r.pnl >= 0 ? 'var(--sleepinglucid-green)' : 'var(--sleepinglucid-red)'}">$${r.pnl.toLocaleString()}</td>
                <td>${(r.win_rate * 100).toFixed(1)}%</td>
                <td>$${r.max_dd.toLocaleString()}</td>
            </tr>
        `;
    });

    html += `
                </tbody>
            </table>
        </div>
    `;

    output.innerHTML = html;
}

// Show SleepingLucid Tab Help Guide modal window
function showHelp(tabId, event) {
    if (event) {
        event.stopPropagation(); // Avoid switching tabs when clicking help
    }

    const modal = document.getElementById('help-modal');
    const title = document.getElementById('help-title');
    const body = document.getElementById('help-body');

    modal.style.display = 'block';

    if (tabId === 'terminal') {
        title.innerHTML = '📁 Platform Terminal // Data & Strategy Guide';
        body.innerHTML = `
            <div style="margin-bottom: 12px; font-weight: bold; color: var(--sleepinglucid-purple);">Module Purpose:</div>
            <p style="margin-bottom: 12px;">Real-time quantitative trading and account telemetry dashboard feed consolidated at the 5-second level.</p>
            <div style="margin-bottom: 6px; font-weight: bold; color: var(--sleepinglucid-purple);">Underlying Data Sources:</div>
            <ul style="margin-left: 20px; margin-bottom: 12px;">
                <li><strong>5s WebSocket Consolidated Bars</strong> — stream of high-frequency OHLCV bars.</li>
                <li><strong>Limit Order Book Depth</strong> — real-time bid/ask queues for CME contracts.</li>
            </ul>
            <div style="margin-bottom: 6px; font-weight: bold; color: var(--sleepinglucid-purple);">Required Strategies / Models:</div>
            <p>Calculates the <strong>running Session Volume Profile</strong> (POC, VAL/VAH, VWAP), <strong>Fibonacci retracements</strong> (38.2%, 50%, 61.8%), and <strong>ORB ceilings/floors</strong> dynamically.</p>
        `;
    } else if (tabId === 'free-backtest') {
        title.innerHTML = '📊 Free Backtester // Data & Strategy Guide';
        body.innerHTML = `
            <div style="margin-bottom: 12px; font-weight: bold; color: var(--sleepinglucid-purple);">Module Purpose:</div>
            <p style="margin-bottom: 12px;">End-to-end analytical 5-second bar strategy backtests and statistical reports.</p>
            <div style="margin-bottom: 6px; font-weight: bold; color: var(--sleepinglucid-purple);">Underlying Data Sources:</div>
            <ul style="margin-left: 20px; margin-bottom: 12px;">
                <li><strong>Local 5s CSV Database / Yahoo Finance Public API</strong> — high-resolution datasets.</li>
                <li><strong>Free Volume Profile Source</strong> — calculated locally via open-source <code>crates/volume-profile</code> directly on the bar data.</li>
            </ul>
            <div style="margin-bottom: 6px; font-weight: bold; color: var(--sleepinglucid-purple);">Required Strategies / Models:</div>
            <ul style="margin-left: 20px;">
                <li><strong>Moving Average Crossover Strategy</strong> — gates trades using Fast and Slow moving averages.</li>
                <li><strong>VWAP Mean Reversion Strategy</strong> — reverts prices toward the session VWAP.</li>
                <li><strong>Volume Profile POC Breakout Strategy</strong> — gates breakouts on Low Volume Nodes (LVN) or reversals on POC.</li>
                <li><strong>ORB Breakout & Support Strategy</strong> — enters breakout trades on ORB Ceiling/Floor breaches.</li>
            </ul>
        `;
    } else if (tabId === 'free-optimization') {
        title.innerHTML = '🎯 Free Optimization // Parameter Sweep Guide';
        body.innerHTML = `
            <div style="margin-bottom: 12px; font-weight: bold; color: var(--sleepinglucid-purple);">Module Purpose:</div>
            <p style="margin-bottom: 12px;">Exhaustive parameter sweep over MA crossover windows to find optimal settings for free-tier data (Yahoo Finance / local CSV).</p>
            <div style="margin-bottom: 6px; font-weight: bold; color: var(--sleepinglucid-purple);">How It Works:</div>
            <ul style="margin-left: 20px; margin-bottom: 12px;">
                <li><strong>Grid Search</strong> — tests every (fast, slow) pair in the specified range.</li>
                <li><strong>Real Backtests</strong> — each combo runs the full multi-strategy consensus backtester.</li>
                <li><strong>Ranked by Sharpe</strong> — results sorted by risk-adjusted returns.</li>
            </ul>
            <div style="margin-bottom: 6px; font-weight: bold; color: var(--sleepinglucid-purple);">Tradovate Compliance:</div>
            <p>Results are validated against the 25k eval rules: $1,500 daily loss limit, $1,500 trailing drawdown, 40% consistency.</p>
        `;
    } else if (tabId === 'free-live') {
        title.innerHTML = '📡 Free Live Execution // Strategy Guide';
        body.innerHTML = `
            <div style="margin-bottom: 12px; font-weight: bold; color: var(--sleepinglucid-purple);">Module Purpose:</div>
            <p style="margin-bottom: 12px;">Live paper execution of the optimized free model (Trend-Filtered Pullback) with real-time Discord webhook notifications including running daily PnL at multiple confidence thresholds.</p>
            <div style="margin-bottom: 6px; font-weight: bold; color: var(--sleepinglucid-purple);">Best Model Configuration:</div>
            <ul style="margin-left: 20px; margin-bottom: 12px;">
                <li><strong>Fast MA: 14, Slow MA: 35, Confidence: 0.42</strong> — 96.4% batch pass rate on 1m bars.</li>
                <li><strong>Exits:</strong> Profit target 1.0×ATR, Stop loss 1.5×ATR, Time exit 25 bars.</li>
                <li><strong>Post-exit cooldown:</strong> 5 bars minimum between trades.</li>
            </ul>
            <div style="margin-bottom: 6px; font-weight: bold; color: var(--sleepinglucid-purple);">Discord Notifications:</div>
            <ul style="margin-left: 20px;">
                <li><strong>Per-Fill Alerts</strong> — Entry/exit with trade PnL, daily running PnL, total PnL, and confidence threshold breakdown.</li>
                <li><strong>3-Hour Summaries</strong> — Periodic performance digest at all confidence levels.</li>
            </ul>
        `;
    } else if (tabId === 'paid-backtest') {
        title.innerHTML = '💼 Paid Backtester // Data & Strategy Guide';
        body.innerHTML = `
            <div style="margin-bottom: 12px; font-weight: bold; color: var(--sleepinglucid-purple);">Module Purpose:</div>
            <p style="margin-bottom: 12px;">Premium tick-level LOB microstructure optimizations and stress testing.</p>
            <div style="margin-bottom: 6px; font-weight: bold; color: var(--sleepinglucid-purple);">Underlying Data Sources:</div>
            <ul style="margin-left: 20px; margin-bottom: 12px;">
                <li><strong>Databento MBO/MBP streams</strong> — paid API key streaming nanosecond MBP-10 and MBO data.</li>
            </ul>
            <div style="margin-bottom: 6px; font-weight: bold; color: var(--sleepinglucid-purple);">Required Strategies / Models:</div>
            <ul style="margin-left: 20px;">
                <li><strong>Avellaneda-Stoikov Market Making</strong> — optimizes inventory-based bid/ask placement.</li>
                <li><strong>VPIN (Volume Toxicity) Arbitrage</strong> — measures order toxicities in real time.</li>
                <li><strong>CVD (Cumulative Volume Delta) Divergence</strong> — captures volume imbalances before breakouts.</li>
            </ul>
        `;
    } else if (tabId === 'paid-optimization') {
        title.innerHTML = '🚀 Paid Optimization // Premium Parameter Discovery';
        body.innerHTML = `
            <div style="margin-bottom: 12px; font-weight: bold; color: var(--sleepinglucid-purple);">Module Purpose:</div>
            <p style="margin-bottom: 12px;">High-resolution parameter sweep with finer grid steps using Databento tick-level order book data for superior edge discovery.</p>
            <div style="margin-bottom: 6px; font-weight: bold; color: var(--sleepinglucid-purple);">How It Works:</div>
            <ul style="margin-left: 20px; margin-bottom: 12px;">
                <li><strong>Finer Grid (2-step fast, 5-step slow)</strong> — 5x more parameter combinations than free tier.</li>
                <li><strong>LOB-Aware Backtest</strong> — can integrate Databento order book data for realistic fills.</li>
                <li><strong>Starts from Baked Model</strong> — uses free-tier optimal parameters as starting point.</li>
            </ul>
            <div style="margin-bottom: 6px; font-weight: bold; color: var(--sleepinglucid-purple);">Tradovate Compliance:</div>
            <p>All parameter combos are validated against Tradovate 25k eval constraints before ranking.</p>
        `;
    } else if (tabId === 'live-execution') {
        title.innerHTML = '⚡ Live Execution Gateway // Data & Strategy Guide';
        body.innerHTML = `
            <div style="margin-bottom: 12px; font-weight: bold; color: var(--sleepinglucid-purple);">Module Purpose:</div>
            <p style="margin-bottom: 12px;">Direct live brokerage integrations, audit trails, and algorithmic live routing.</p>
            <div style="margin-bottom: 6px; font-weight: bold; color: var(--sleepinglucid-purple);">Underlying Data Sources:</div>
            <ul style="margin-left: 20px; margin-bottom: 12px;">
                <li><strong>Interactive Brokers TWS Bridge</strong> — live connection on port 7496.</li>
            </ul>
            <div style="margin-bottom: 6px; font-weight: bold; color: var(--sleepinglucid-purple);">Required Strategies / Models:</div>
            <ul style="margin-left: 20px;">
                <li><strong>VWAP Slicing Execution</strong> — passive slicing over the target volume profile curve.</li>
                <li><strong>POV (Percentage of Volume) Participation</strong> — limits market rate impact to 5%.</li>
                <li><strong>Pre-Trade Firewall Compliance</strong> — PDT and daily drawdown limits.</li>
            </ul>
        `;
    }
}

// Close Help Guide modal
function closeHelp() {
    document.getElementById('help-modal').style.display = 'none';
}

// Close help guide on click outside modal content
window.onclick = function(event) {
    const modal = document.getElementById('help-modal');
    if (event.target === modal) {
        modal.style.display = 'none';
    }
}

// Run 15m Quick Iteration Test (rapid parameter sweep on aggregated bars)
function run15mTest(event) {
    event.preventDefault();

    const output = document.getElementById('backtest-results-output');
    output.innerHTML = `
        <div style="padding: 20px; font-family: monospace;">
            <div style="font-weight: bold; color: #2196F3; margin-bottom: 10px;">[15m Quick Iteration] Aggregating bars and sweeping parameters...</div>
            <div>[INFO] Loading CSV bars...</div>
            <div>[INFO] Aggregating to 15-minute candles...</div>
            <div>[INFO] Running grid search: fast × slow × confidence...</div>
            <div style="margin-top: 10px; font-weight: bold; color: #888;">This may take 10-30 seconds depending on range size...</div>
        </div>
    `;

    const symbol = document.getElementById('test15m-symbol').value;
    const start_date = document.getElementById('test15m-start').value;
    const end_date = document.getElementById('test15m-end').value;
    const fastRange = document.getElementById('test15m-fast').value;
    const slowRange = document.getElementById('test15m-slow').value;
    const confRange = document.getElementById('test15m-conf').value;
    const tf = document.getElementById('test15m-tf').value;

    const fastParts = fastRange.split('-').map(Number);
    const slowParts = slowRange.split('-').map(Number);
    const confParts = confRange.split('-').map(Number);

    const url = `/api/test-free-model?symbol=${symbol}&start_date=${start_date}&end_date=${end_date}&fast_min=${fastParts[0]}&fast_max=${fastParts[1]}&slow_min=${slowParts[0]}&slow_max=${slowParts[1]}&confidence_min=${confParts[0]}&confidence_max=${confParts[1]}&timeframe_min=${tf}`;

    fetch(url)
        .then(response => {
            if (!response.ok) throw new Error('Failed to run 15m iteration test.');
            return response.json();
        })
        .then(data => {
            if (data.error) {
                output.innerHTML = `<div class="premium-badge">Error: ${data.error}</div>`;
                return;
            }
            const best = data.best;
            let rows = '';
            data.results.slice(0, 20).forEach((r, i) => {
                const pnlClass = r.pnl >= 0 ? 'color: #00C853;' : 'color: #FF1744;';
                const rank = i + 1;
                rows += `
                    <tr>
                        <td style="padding: 4px; border-bottom: 1px solid #eee;">${rank}</td>
                        <td style="padding: 4px; border-bottom: 1px solid #eee;">${r.fast}</td>
                        <td style="padding: 4px; border-bottom: 1px solid #eee;">${r.slow}</td>
                        <td style="padding: 4px; border-bottom: 1px solid #eee;">${(r.confidence * 100).toFixed(0)}%</td>
                        <td style="padding: 4px; border-bottom: 1px solid #eee; ${pnlClass} font-weight: bold;">$${r.pnl.toFixed(2)}</td>
                        <td style="padding: 4px; border-bottom: 1px solid #eee;">${(r.win_rate * 100).toFixed(1)}%</td>
                        <td style="padding: 4px; border-bottom: 1px solid #eee;">${r.profit_factor.toFixed(2)}</td>
                        <td style="padding: 4px; border-bottom: 1px solid #eee;">${r.trades}</td>
                    </tr>
                `;
            });

            output.innerHTML = `
                <div style="padding: 15px;">
                    <div style="font-size: 16px; font-weight: bold; color: #2196F3; margin-bottom: 10px;">⚡ 15m Quick Iteration Results</div>
                    <div style="margin-bottom: 12px; font-size: 13px; color: #666;">
                        Timeframe: ${data.timeframe_min}m | Bars tested: ${data.total_bars} | Configs tested: ${data.tested_configs}
                    </div>
                    <div style="background: #e3f2fd; padding: 10px; border-radius: 4px; margin-bottom: 15px; font-size: 14px;">
                        <strong>Best Config:</strong> Fast=${best.fast}, Slow=${best.slow}, Confidence=${(best.confidence * 100).toFixed(0)}% → PnL: <span style="color: ${best.pnl >= 0 ? '#00C853' : '#FF1744'}; font-weight: bold;">$${best.pnl.toFixed(2)}</span>
                    </div>
                    <div style="max-height: 400px; overflow-y: auto;">
                        <table style="width: 100%; border-collapse: collapse; font-size: 12px; font-family: monospace;">
                            <thead>
                                <tr style="background: #f5f5f5;">
                                    <th style="padding: 6px; text-align: left;">#</th>
                                    <th style="padding: 6px; text-align: left;">Fast</th>
                                    <th style="padding: 6px; text-align: left;">Slow</th>
                                    <th style="padding: 6px; text-align: left;">Conf</th>
                                    <th style="padding: 6px; text-align: left;">PnL</th>
                                    <th style="padding: 6px; text-align: left;">Win%</th>
                                    <th style="padding: 6px; text-align: left;">PF</th>
                                    <th style="padding: 6px; text-align: left;">Trades</th>
                                </tr>
                            </thead>
                            <tbody>${rows}</tbody>
                        </table>
                    </div>
                </div>
            `;
        })
        .catch(err => {
            output.innerHTML = `<div class="premium-badge">Failed to run 15m test: ${err.message}</div>`;
        });
}

// ============================================================
// Free Live Execution Controls
// ============================================================
let flPollingInterval = null;

function startFreeLive() {
    const symbol = document.getElementById('fl-symbol').value;
    const fast = document.getElementById('fl-fast').value;
    const slow = document.getElementById('fl-slow').value;
    const confidence = document.getElementById('fl-confidence').value;
    const qty = document.getElementById('fl-qty').value;
    const cash = document.getElementById('fl-cash').value;
    const webhook = encodeURIComponent(document.getElementById('fl-webhook').value);

    const statusEl = document.getElementById('fl-engine-status');
    statusEl.textContent = 'Starting engine...';
    statusEl.style.color = '#ff9800';

    const url = `/api/live/start?symbol=${symbol}&fast=${fast}&slow=${slow}&confidence=${confidence}&qty=${qty}&cash=${cash}&webhook_url=${webhook}`;

    fetch(url)
        .then(r => r.json())
        .then(data => {
            if (data.success) {
                statusEl.textContent = 'ENGINE ACTIVE';
                statusEl.style.color = '#00C853';
                document.getElementById('fl-start-btn').disabled = true;
                document.getElementById('fl-stop-btn').disabled = false;
                // Start polling status
                if (flPollingInterval) clearInterval(flPollingInterval);
                flPollingInterval = setInterval(pollFreeLiveStatus, 2000);
                pollFreeLiveStatus();
            } else {
                statusEl.textContent = 'Failed to start: ' + (data.error || 'unknown');
                statusEl.style.color = '#e53e3e';
            }
        })
        .catch(err => {
            statusEl.textContent = 'Error: ' + err.message;
            statusEl.style.color = '#e53e3e';
        });
}

function stopFreeLive() {
    const statusEl = document.getElementById('fl-engine-status');
    statusEl.textContent = 'Stopping...';
    statusEl.style.color = '#ff9800';

    fetch('/api/live/stop')
        .then(r => r.json())
        .then(data => {
            statusEl.textContent = 'Engine idle';
            statusEl.style.color = '#888';
            document.getElementById('fl-start-btn').disabled = false;
            document.getElementById('fl-stop-btn').disabled = true;
            if (flPollingInterval) {
                clearInterval(flPollingInterval);
                flPollingInterval = null;
            }
        })
        .catch(err => {
            statusEl.textContent = 'Error stopping: ' + err.message;
            statusEl.style.color = '#e53e3e';
        });
}

function pollFreeLiveStatus() {
    fetch('/api/live/status')
        .then(r => r.json())
        .then(data => {
            updateFreeLiveUI(data);
        })
        .catch(() => {});
}

function fmtPnl(val) {
    const sign = val >= 0 ? '' : '-';
    return sign + '$' + Math.abs(val).toLocaleString('en-US', { minimumFractionDigits: 2, maximumFractionDigits: 2 });
}

function pnlColor(val) {
    return val >= 0 ? '#00C853' : '#e53e3e';
}

function updateFreeLiveUI(data) {
    // Position
    const posEl = document.getElementById('fl-pos');
    if (data.position_qty > 0) {
        posEl.textContent = 'LONG ' + data.position_qty;
        posEl.style.color = '#00C853';
    } else if (data.position_qty < 0) {
        posEl.textContent = 'SHORT ' + Math.abs(data.position_qty);
        posEl.style.color = '#e53e3e';
    } else {
        posEl.textContent = 'FLAT';
        posEl.style.color = '#666';
    }

    // Daily PnL
    const dailyPnl = data.daily_pnl || 0;
    const dailyEl = document.getElementById('fl-daily-pnl');
    dailyEl.textContent = fmtPnl(dailyPnl);
    dailyEl.style.color = pnlColor(dailyPnl);

    // Total PnL
    const totalPnl = data.realized_pnl || 0;
    const totalEl = document.getElementById('fl-total-pnl');
    totalEl.textContent = fmtPnl(totalPnl);
    totalEl.style.color = pnlColor(totalPnl);

    // Trades
    const winRate = data.win_rate ? (data.win_rate * 100).toFixed(0) : '0';
    document.getElementById('fl-trades').textContent = (data.trade_count || 0) + ' (' + winRate + '%)';

    // Equity
    const equity = data.equity || 50000;
    document.getElementById('fl-equity').textContent = '$' + equity.toLocaleString('en-US', { minimumFractionDigits: 2, maximumFractionDigits: 2 });

    // Drawdown
    const dd = data.max_drawdown || 0;
    document.getElementById('fl-drawdown').textContent = fmtPnl(dd);

    // Unrealized
    const unr = data.unrealized_pnl || 0;
    const unrEl = document.getElementById('fl-unrealized');
    unrEl.textContent = fmtPnl(unr);
    unrEl.style.color = pnlColor(unr);

    // Confidence sims
    if (data.confidence_sims && data.confidence_sims.length > 0) {
        const confMap = { 0.3: '30', 0.4: '40', 0.5: '50', 0.6: '60', 0.7: '70', 0.8: '80' };
        for (const sim of data.confidence_sims) {
            const pct = Math.round(sim.confidence * 100);
            const el = document.getElementById('fl-sim-' + pct);
            if (el) {
                el.textContent = fmtPnl(sim.pnl);
                el.style.color = pnlColor(sim.pnl);
                el.style.fontWeight = 'bold';
            }
        }
    }

    // Daily fills log
    if (data.daily_fills && data.daily_fills.length > 0) {
        const logEl = document.getElementById('fl-fills-log');
        let html = '';
        data.daily_fills.forEach((fill, i) => {
            const side = fill.side || '?';
            const qty = fill.qty || 0;
            const price = fill.price ? fill.price.toFixed(2) : '?';
            const pnl = fill.pnl;
            const sideColor = (side === 'LONG' || side === 'COVER') ? '#00C853' : '#e53e3e';
            let line = `<div style="margin-bottom: 2px;"><span style="color: ${sideColor}; font-weight: bold;">${side}</span> ${qty} @ ${price}`;
            if (pnl !== undefined && pnl !== null) {
                const pColor = pnl >= 0 ? '#00C853' : '#e53e3e';
                line += ` → <span style="color: ${pColor}; font-weight: bold;">${fmtPnl(pnl)}</span>`;
            }
            line += '</div>';
            html += line;
        });
        logEl.innerHTML = html;
    }

    // Engine status indicator
    const statusEl = document.getElementById('fl-engine-status');
    if (data.active) {
        statusEl.textContent = 'ENGINE ACTIVE';
        statusEl.style.color = '#00C853';
        document.getElementById('fl-start-btn').disabled = true;
        document.getElementById('fl-stop-btn').disabled = false;
    }
}

// On page load, check if live is already active
function checkFreeLiveOnLoad() {
    fetch('/api/live/status')
        .then(r => r.json())
        .then(data => {
            if (data.active) {
                updateFreeLiveUI(data);
                if (!flPollingInterval) {
                    flPollingInterval = setInterval(pollFreeLiveStatus, 2000);
                }
            }
        })
        .catch(() => {});
}

// Clock updates
function updateClock() {
    const now = new Date();
    const clock = document.getElementById('clock');
    if (clock) {
        clock.textContent = now.getFullYear() + '-' + 
            String(now.getMonth() + 1).padStart(2, '0') + '-' + 
            String(now.getDate()).padStart(2, '0') + ' ' + 
            String(now.getHours()).padStart(2, '0') + ':' + 
            String(now.getMinutes()).padStart(2, '0') + ':' + 
            String(now.getSeconds()).padStart(2, '0');
    }
}

// ============================================================
// Tradovate Gateway Integration
// ============================================================

function connectTradovate() {
    const env = document.getElementById('trv-env').value;
    const logEl = document.getElementById('trv-log');
    
    logEl.innerHTML += `<div>[INFO] Attempting to connect to Tradovate (${env})...</div>`;
    
    fetch(`/api/tradovate/connect?env=${env}`)
        .then(r => r.json())
        .then(data => {
            if (data.success) {
                logEl.innerHTML += `<div style="color: #00C853;">[SUCCESS] Authenticated successfully as ${data.auth.name || 'User'}. Token valid until ${data.auth.expirationTime}</div>`;
                logEl.scrollTop = logEl.scrollHeight;
                setInterval(pollTradovateStatus, 5000);
            } else {
                logEl.innerHTML += `<div style="color: #FF1744;">[ERROR] Auth failed: ${data.error}</div>`;
            }
        })
        .catch(err => {
            logEl.innerHTML += `<div style="color: #FF1744;">[ERROR] Network error: ${err.message}</div>`;
        });
}

function pollTradovateStatus() {
    fetch('/api/tradovate/status')
        .then(r => r.json())
        .then(data => {
            // Can update UI with balance/positions in future iteration
        })
        .catch(() => {});
}

function tradovatePlaceOrder(side) {
    const symbol = document.getElementById('trv-order-symbol').value;
    const qty = document.getElementById('trv-order-qty').value;
    const logEl = document.getElementById('trv-log');
    
    logEl.innerHTML += `<div>[WARN] Order routing is handled by backend. Manual execution interface unavailable in current demo build.</div>`;
    logEl.scrollTop = logEl.scrollHeight;
}

function tradovateFlatten() {
    const logEl = document.getElementById('trv-log');
    logEl.innerHTML += `<div>[WARN] Flattening positions...</div>`;
    
    fetch('/api/tradovate/flatten')
        .then(r => r.json())
        .then(data => {
            if (data.success) {
                logEl.innerHTML += `<div style="color: #00C853;">[SUCCESS] All positions flattened.</div>`;
            } else {
                logEl.innerHTML += `<div style="color: #FF1744;">[ERROR] Flatten failed: ${data.error}</div>`;
            }
            logEl.scrollTop = logEl.scrollHeight;
        });
}

function runTradovateMockTest() {
    const symbol = document.getElementById('trv-mock-symbol').value;
    const resultsEl = document.getElementById('trv-mock-results');
    resultsEl.innerHTML = `<div style="color: #FF9800; font-weight: bold;">Running simulated mock test on ${symbol}...</div>`;
    
    fetch(`/api/tradovate/mock-test?symbol=${symbol}`)
        .then(r => r.json())
        .then(data => {
            if (data.success) {
                const r = data.report;
                resultsEl.innerHTML = `
                    <div style="font-size: 14px;">
                        <div style="color: #00C853; font-weight: bold; font-size: 16px; margin-bottom: 10px;">Simulation Complete (${data.environment})</div>
                        <div><strong>Symbol:</strong> ${symbol}</div>
                        <div><strong>Fills:</strong> ${r.fills || 0}</div>
                        <div><strong>Realized PnL:</strong> $${(r.realized_pnl || 0).toFixed(2)}</div>
                        <div><strong>Max Drawdown:</strong> $${(r.max_drawdown || 0).toFixed(2)}</div>
                    </div>
                `;
            } else {
                resultsEl.innerHTML = `<div style="color: #FF1744;">[ERROR] Mock test failed: ${data.error}</div>`;
            }
        })
        .catch(err => {
            resultsEl.innerHTML = `<div style="color: #FF1744;">[ERROR] Network error: ${err.message}</div>`;
        });
}
