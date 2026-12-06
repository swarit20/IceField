const { chromium } = require('playwright-core');
const path = require('node:path');
const fs = require('node:fs');
const assert = require('node:assert/strict');
const {pathToFileURL} = require('node:url');
const base = __dirname;
const images = path.join(base, 'walkthrough-images');
fs.mkdirSync(images,{recursive:true});

async function popup(browser) {
  const page = await browser.newPage({viewport:{width:350,height:600},deviceScaleFactor:1});
  const errors=[];
  page.on('pageerror',err=>errors.push(err.message));
  await page.addInitScript(()=>{
    const state={lastResult:'Download handoff failed. Native host has exited.'};
    const listeners=[];
    window.demoOnline=true;
    window.browser={storage:{local:{
      async get(defaults){return {...defaults,...state};},
      async set(values){Object.assign(state,values);},
      async remove(keys){for (const key of [].concat(keys)){const oldValue=state[key];delete state[key];listeners.forEach(fn=>fn({[key]:{oldValue}},'local'));}}
    },onChanged:{addListener(fn){listeners.push(fn);}}},runtime:{
      getManifest(){return {version:'0.5.10'};},
      async sendMessage(){return window.demoOnline ? {ok:true,status:'installed',connected:true} : {ok:false,error:'Open SignalField to reconnect.'};}
    }};
  });
  await page.goto(pathToFileURL(path.join(base,'extension','popup.html')).href);
  const screenshot=async(name)=>{
    const width=await page.evaluate(()=>document.documentElement.scrollWidth);
    assert.equal(width,350,'horizontal overflow');
    const height=await page.locator('main').evaluate(el=>Math.ceil(el.getBoundingClientRect().bottom)+parseFloat(getComputedStyle(document.body).paddingBottom||0));
    await page.screenshot({path:path.join(images,name+'.png'),clip:{x:0,y:0,width:350,height:Math.min(height,600)}});
  };
  await page.getByText('Connected',{exact:true}).waitFor();
  assert(!await page.getByText(/Native host has exited/).isVisible());
  await screenshot('extension-capture');
  await page.getByRole('tab',{name:'Exceptions'}).click();
  await screenshot('extension-exceptions');
  await page.getByRole('tab',{name:'Capture'}).click();
  await page.getByRole('button',{name:'Custom',exact:true}).first().click();
  await page.locator('#extensions').focus();
  await screenshot('extension-custom');
  await page.getByRole('button',{name:'All',exact:true}).click();
  await page.evaluate(()=>window.demoOnline=false);
  await page.getByText('Connected',{exact:true}).click();
  await page.getByText('Disconnected',{exact:true}).waitFor();
  await page.locator('#connPill').evaluate(el=>Promise.all(el.getAnimations().map(animation=>animation.finished)));
  await screenshot('extension-disconnected');
  assert.deepEqual(errors,[]);
  console.log('Four extension states passed at 350 CSS pixels.');
  await page.close();
}
async function desktop(browser) {
  const page=await browser.newPage({viewport:{width:1100,height:720},deviceScaleFactor:1});
  const errors=[];
  page.on('pageerror',err=>errors.push(err.message));
  const dist=path.join(base,'dist');
  await page.route('http://simulation.test/**',route=>{
    const pathname=new URL(route.request().url()).pathname;
    const file=path.join(dist,pathname==='/'?'index.html':pathname);
    return fs.existsSync(file)?route.fulfill({path:file}):route.fulfill({status:404});
  });
  await page.goto('http://simulation.test/');
  const version=page.getByRole('button',{name:/SignalField v0\.1\.19/});
  await version.click();
  const dialog=page.getByRole('dialog',{name:/SignalField/i});
  await dialog.waitFor();
  const shoot=async name=>{
    const box=await dialog.boundingBox();
    const x=Math.floor(box.x)-22, y=Math.floor(box.y)-18;
    await page.screenshot({path:path.join(images,name+'.png'),clip:{x,y,width:1100-x,height:720-y}});
  };
  await shoot('version-default');
  await dialog.getByRole('button',{name:'Check for updates'}).click();
  await page.getByText('Checked just now',{exact:true}).waitFor();
  await shoot('version-checked');
  await page.keyboard.press('Escape'); await dialog.waitFor({state:'hidden'});
  await version.click(); await page.mouse.click(450,75); await dialog.waitFor({state:'hidden'});
  assert.deepEqual(errors,[]);
  console.log('Version check and both dismiss actions passed.');
  await page.close();
}
(async()=>{
  const browser=await chromium.launch({executablePath:'C:/Program Files/Google/Chrome/Application/chrome.exe'});
  try {if(process.argv[2]==='popup') await popup(browser);else await desktop(browser);}
  finally{await browser.close();}
})().catch(err=>{console.error(err);process.exitCode=1});

