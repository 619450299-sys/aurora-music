import { chromium } from 'playwright';
const b = await chromium.launch();
const p = await b.newPage({ viewport: { width: 1320, height: 860 }, deviceScaleFactor: 2 });
await p.goto('http://localhost:5199/preview.html', { waitUntil: 'networkidle' });
await p.waitForTimeout(2500);
// 只截播放栏卡片
const card = p.locator('section').first();
await card.screenshot({ path: '/tmp/np.png' });
await b.close();
