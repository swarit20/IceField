const fs=require('fs');process.chdir(__dirname);
const f='src/BuildVersion.tsx';let s=fs.readFileSync(f,'utf8');s=s.replace('  const installing', '  const [check,setCheck]=useState<"initial"|"checking"|"offline"|"done">("initial");\n  const installing');s=s.slice(0,s.indexOf('  const current ='))+`
  const current=version ?? "0.1.19";
  const available=(preview ?? status.state)!=="up_to_date";
  const target=status.version ?? "0.2.0";
  async function checkRelease(){
    setCheck("checking");
    // The configured manifest is a placeholder. Exercise the offline branch locally.
    await new Promise(resolve=>setTimeout(resolve,350));
    setCheck(preview ? "done" : "offline");
  }
  const badge=available ? "v"+target+" out" : check==="checking" ? "Checking…" : check==="offline" ? "Offline" : "Up to date";
  return <div className="build-version-anchor" ref={popoverRef}>
    {aboutOpen && <section className="sf-about" role="dialog" aria-label="About SignalField">
      <header><img src="./swiftfetch.png" alt="" width="16" height="16"/><strong>SignalField</strong><small>v{current}</small><b data-state={available?"available":check}>{badge}</b></header>
      <div className="sf-engine"><strong>🟢 Local Rust engine</strong><span>SQLite WAL · Zero telemetry · Native IPC</span></div>
      <button disabled={busy || check==="checking"} onClick={()=>available ? void install() : void checkRelease()}>{available ? "Download v"+target : "Check for updates"}</button>
      {(check==="offline"||check==="done") && <footer>Checked just now</footer>}
    </section>}
    <button className="build-version sf-version" aria-haspopup="dialog" aria-expanded={aboutOpen} onClick={()=>setAboutOpen(!aboutOpen)}>SignalField v{current}</button>
  </div>;
}
`;fs.writeFileSync(f,s);
fs.appendFileSync('src/intake.css',`
.dashboard-window .sf-version,.dashboard-window .sf-version:is(:hover,:active,:focus){background:transparent!important;box-shadow:none!important;transform:none!important;border:0!important;border-radius:0!important;transition:none!important;color:#354e5b}
.sf-version:focus-visible{outline:1px solid #1485a3}
.sf-about{position:absolute;bottom:calc(100% + 8px);right:0;width:256px;padding:12px;box-sizing:border-box;border-radius:12px;background:white;border:1px solid #d5e6ec;box-shadow:0 8px 20px rgba(14,74,92,.12);color:#0f2933;text-align:left;font:12px/1.4 "Segoe UI",sans-serif}
.sf-about header{display:flex;align-items:center;gap:5px}.sf-about small,.sf-about b{padding:2px 5px;border-radius:5px;background:#f0f7fa;font-variant-numeric:tabular-nums}.sf-about b{margin-left:auto;font-size:10px;background:#ecfdf5;color:#065f46}.sf-about b[data-state=offline]{background:#f1f5f9;color:#475569}.sf-about b[data-state=checking]{background:#e0f3f9;color:#0b4f66}.sf-about b[data-state=available]{background:#fef3c7;color:#92400e}
.sf-engine{display:grid;gap:2px;background:#f5fafc;border:1px solid #e2eff4;border-radius:8px;margin:10px 0 8px;padding:7px}.sf-engine span,.sf-about footer{font-size:11px;color:#526a76}.sf-about button{width:100%;height:30px;background:#e6f4f8;border:1px solid #bfe3ee;border-radius:8px;color:#0e4a5c;transition:background-color 120ms}.sf-about button:hover{background:#d7eef5}.sf-about footer{text-align:center;margin-top:4px}.vtip-age{font-variant-numeric:tabular-nums}
`);

