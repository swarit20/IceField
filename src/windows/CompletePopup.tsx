import { useEffect, useRef, useState, type ReactNode } from "react";
import { motion } from "framer-motion";
import { ArrowUpRight, Check, Ellipsis, FolderOpen, LoaderCircle, ShieldAlert, ShieldCheck, ShieldQuestion, Trash2, X } from "lucide-react";
import { invoke } from "@tauri-apps/api/core";
import { Tile } from "../Controls";
import { JellyGlassButton } from "../components/JellyGlassButton";
import { afterPaint, fitPopupHeight, windowAction } from "../platform";
import { fmt, speed, type Desk, type Job } from "../useDesk";

export function WindowHeader({children,icon,close}:{children:ReactNode;icon:ReactNode;close:()=>void}){
  return <header className="result-title" onMouseDown={e=>{if(e.button===0 && !(e.target as Element).closest("button"))void windowAction("startDragging");}}>
    <span className="result-mark">{icon}</span><h1>{children}</h1><button title="Close" aria-label="Close window" onClick={close}><X size={17}/></button>
  </header>;
}
export function ScanBadge({job}:{job:Job}){
  const status=job.av_status || "unavailable";
  const Icon=status==="threat"?ShieldAlert:status==="clean"?ShieldCheck:status==="scanning"?LoaderCircle:ShieldQuestion;
  return <span className={"av-chip "+status} title={job.av_details || job.av_engine || "No scan result"}><Icon size={12}/>{status==="threat"?"File compromised":status==="scanning"?"Scanning":status==="clean"?"Verified clean":"Scan unavailable"}</span>;
}
function duration(ms:number){
  const s=Math.max(1,Math.round(ms/1000));
  return s>=3600?Math.floor(s/3600)+"h "+Math.floor((s%3600)/60)+"m":s>=60?Math.floor(s/60)+"m "+(s%60)+"s":s+"s";
}
export function CompletePopup({job,d,id}:{job?:Job;d:Desk;id:number}){
  const [busy,setBusy]=useState(false),[armed,arm]=useState(false),[removed,setRemoved]=useState(false),[error,report]=useState(""),[optimisticScan,setOptimisticScan]=useState(false);
  const locked=useRef(false),timer=useRef<number>(),closing=useRef<number>();
  const root = useRef<HTMLElement>(null);
  const count=d.data.countdown?.id===id?d.data.countdown:null;
  useEffect(()=>afterPaint(()=>{void windowAction("show").then(()=>windowAction("setFocus"));}),[]);
  useEffect(() => root.current ? fitPopupHeight(root.current, 440, report) : undefined, []);
  useEffect(()=>()=>{clearTimeout(timer.current);clearTimeout(closing.current);},[]);
  useEffect(()=>{if(count && !count.deadline)void invoke("acknowledge_power",{id});},[id,count?.deadline]);
  useEffect(()=>{if(job?.av_status && job.av_status!=="scanning")setOptimisticScan(false);},[job?.av_status]);
  const close=()=>{if(count)void invoke("cancel_power");void windowAction("close");};
  async function run(fn:()=>Promise<unknown>){if(locked.current)return;locked.current=true;setBusy(true);report("");try{await fn();}catch(e){report(String(e));}finally{locked.current=false;setBusy(false);}}
  function startScan(){if(scanning||busy||!path)return;setOptimisticScan(true);void run(async()=>{try{await invoke("scan_downloaded_file",{path});}catch(e){setOptimisticScan(false);throw e;}});}
  const path=job?.destination_path || "";
  const rawState=job?.av_status || "unavailable";
  const scanning=optimisticScan || rawState==="scanning";
  const state=scanning?"scanning":rawState,threat=state==="threat";
  const deleted=removed || job?.status==="deleted_threat";
  const elapsed=job?.active_ms || Math.max(0,(job?.updated_ms||0)-(job?.created_ms||0));
  const size=job?.total_bytes??job?.downloaded??0;
  const engine=job?.av_engine || "antivirus";
  const check=<motion.svg viewBox="0 0 24 24" width="21" height="21" aria-hidden><motion.path d="m4 12 5 5L20 6" fill="none" stroke="currentColor" strokeWidth="2.5" strokeLinecap="round" strokeLinejoin="round" initial={{pathLength:0}} animate={{pathLength:1}} transition={{type:"spring",stiffness:120,damping:17}}/></motion.svg>;
  return <motion.section ref={root} className={"result-glass complete-glass "+(threat&&!deleted?"compromised":"")} animate={{x:threat&&!deleted?[0,-3,3,-1,0]:0}} transition={{duration:.34}}>
    <WindowHeader icon={threat&&!deleted?<ShieldAlert size={21}/>:check} close={close}>{deleted?"File removed":threat?"Threat Detected — File Compromised":"Download Complete"}</WindowHeader>
    <div className="result-body">
    {!job?<p role="status">{d.error || "Loading download…"}</p>:deleted?<div className="av-banner clean" role="status"><Check/>Permanently deleted from disk</div>:<>
      <div className="result-file"><Tile job={job}/><strong>{job.display_name}</strong></div>
      <div className="result-metrics"><div><small>File size</small><b>{fmt(size)}</b></div><div><small>Average speed</small><b>{elapsed?speed(size*1000/elapsed,d.speedUnit):"—"}</b></div><div><small>Elapsed</small><b>{elapsed?duration(elapsed):"—"}</b></div></div>
      <div className="result-path" title={path}><FolderOpen size={14}/><span dir="ltr">{path.replace(/^\\\\\?\\UNC\\/i,"\\\\").replace(/^\\\\\?\\/,"").replace(/[\\/][^\\/]+$/,"")}</span></div>
      <div className={"av-banner "+state} role={threat?"alert":"status"}>
        {threat?<ShieldAlert/>:scanning?<LoaderCircle className="spin"/>:state==="clean"?<ShieldCheck/>:<ShieldQuestion/>}
        <div><strong>{threat?"File compromised":scanning?"Scanning with "+engine+"…":state==="clean"?"Verified clean":"Antivirus check optional"}</strong>
        <p>{threat?(engine+" · "+job.av_details):scanning?"Checking the downloaded file.":state==="clean"?("No threats found by "+engine+". "+(job.av_details||"").replace(/^No threats reported\.?\s*/,"")):"Use Scan with Antivirus below to inspect this file on demand."}</p>
        {threat&&<p>Opening this file may harm your system.</p>}
        {state==="unavailable"&&<div className="av-links"><button onClick={()=>run(()=>invoke("open_completion_settings"))}>Configure AV</button></div>}
        </div>{scanning&&<i className="scan-sweep"/>}
      </div>
      {count&&<div className="power-line">{count.action} in {count.deadline?Math.max(0,Math.ceil((count.deadline-Date.now())/1000)):15}s <button onClick={()=>invoke("cancel_power")}>Cancel action</button></div>}
      {error&&<p className="result-error" role="alert">{error}</p>}
      <div className={"result-actions "+(threat?"threat-actions":"")}>
      {threat?<><JellyGlassButton className="purge" disabled={busy} onClick={()=>run(async()=>{await invoke("permanently_delete_downloaded_file",{id,path});setRemoved(true);closing.current=window.setTimeout(close,1100);})}><Trash2 size={15}/>Permanently Delete</JellyGlassButton>
        <JellyGlassButton className="override" disabled={busy} onClick={()=>run(async()=>{if(!armed){await invoke("arm_open_anyway",{path});arm(true);timer.current=window.setTimeout(()=>arm(false),4000);}else{clearTimeout(timer.current);arm(false);await invoke("open_downloaded_file",{path,confirmed:true});close();}})}>{armed?"Confirm Open?":"Open Anyway"}</JellyGlassButton></>:
        <><JellyGlassButton variant="primary" className="primary3" disabled={scanning||busy} onClick={()=>run(async()=>{await invoke("open_downloaded_file",{path});close();})}><ArrowUpRight size={14}/>Open File</JellyGlassButton>
        <JellyGlassButton disabled={scanning||busy} onClick={startScan}>{scanning?<LoaderCircle size={13} className="spin"/>:<ShieldCheck size={13}/>}{scanning?"Scanning…":state==="clean"?"Scan again":"Scan Antivirus"}</JellyGlassButton>
        <JellyGlassButton disabled={scanning||busy} onClick={()=>run(async()=>{if(await invoke<boolean>("open_file_with",{path}))close();})}><Ellipsis size={13}/>Open With…</JellyGlassButton>
        <JellyGlassButton disabled={busy} onClick={()=>run(async()=>{await invoke("reveal_downloaded_file",{path});close();})}><FolderOpen size={13}/>Open Folder</JellyGlassButton><JellyGlassButton onClick={close}>Close</JellyGlassButton></>}
      </div>
    </>}
    </div></motion.section>;
}
