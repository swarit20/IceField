import { useEffect, useState } from "react";
export const grids = { Low:[36,20,1], Balanced:[64,36,1.5], Ultra:[112,64,2] } as const;
export type Tuning = { resolution:keyof typeof grids; jigginess:number; waveSpeed:number };
export const defaults:Tuning = {resolution:"Balanced",jigginess:40,waveSpeed:1};
const storageKey="signalfield.simulation.mesh";
function saved():Tuning {
  try {
    const value=JSON.parse(localStorage.getItem(storageKey) || "{}");
    return {resolution:Object.hasOwn(grids,value.resolution)?value.resolution:"Balanced",
      jigginess:Number.isFinite(value.jigginess)?Math.max(0,Math.min(100,value.jigginess)):40,
      waveSpeed:Number.isFinite(value.waveSpeed)?Math.max(.25,Math.min(3,value.waveSpeed)):1};
  } catch {return defaults;}
}
type Run = {start:number; target:number};
export function useLab(visible:boolean) {
  const [tuning,setTuning]=useState(saved);
  const [mode,setMode]=useState<"off"|"manual"|"test">("off");
  const [preset,setPreset]=useState(500);
  const [run,setRun]=useState<Run|null>(null);
  const [elapsed,setElapsed]=useState(0);
  const [rate,setRate]=useState(0);
  const [samples,setSamples]=useState<number[]>([]);
  useEffect(()=>{try {localStorage.setItem(storageKey,JSON.stringify(tuning));} catch {}},[tuning]);
  function record(mbps:number){setRate(mbps);setSamples(prev=>[...prev.slice(-35),mbps*125000]);}
  function manual(mbps:number){setRun(null);setMode("manual");record(mbps);}
  function start(){setMode("test");setSamples([]);setElapsed(0);setRate(0);setRun({start:performance.now(),target:preset});}
  function off(){setMode("off");setRun(null);setSamples([]);setElapsed(0);setRate(0);}
  useEffect(()=>{
    if(!visible || !run)return;
    function tick(){
      if(!run)return;
      const t=Math.min(15,(performance.now()-run.start)/1000);
      const ramp=Math.min(1,t/3,(15-t)/2.5);
      const envelope=ramp*ramp*(3-2*ramp);
      record(run.target*envelope*(1+.05*Math.sin(t*4)+.03*Math.sin(t*7.6)));
      setElapsed(t);
      if(t===15)setRun(null);
    }
    tick();const id=setInterval(tick,160);return ()=>clearInterval(id);
  },[visible,run]);
  return {mode,rate,samples,elapsed,preset,setPreset,tuning,setTuning,manual,start,off,run};
}
export function FieldLab({lab}:{lab:ReturnType<typeof useLab>}) {
 const {tuning,setTuning}=lab;
 return <details className="field-lab"><summary>Lab</summary><div className="lab-panel">
 <fieldset><legend>Simulated traffic</legend>
 <label>Peak target <select value={lab.preset} onChange={e=>lab.setPreset(+e.target.value)}>{[15,100,500,1000].map(v=><option key={v} value={v}>{v===1000?"1 Gbps":v+" Mbps"}</option>)}</select></label>
 <button onClick={lab.start}>Run Fake Speedtest</button>
 {lab.mode==="test" && <label>Elapsed <output>{lab.elapsed.toFixed(1)} / 15 s</output><progress max={15} value={lab.elapsed}/></label>}
 <label>Manual throughput <output>{Math.round(lab.rate)} Mbps</output><input type="range" aria-label="Manual throughput" min="0" max="1000" value={Math.round(lab.rate)} onChange={e=>lab.manual(+e.target.value)}/></label>
 <button onClick={lab.off} disabled={lab.mode==="off"}>Simulation Off</button></fieldset>
 <fieldset><legend>3D graph resolution</legend><div>{(Object.keys(grids) as (keyof typeof grids)[]).map(resolution=><button key={resolution} aria-pressed={resolution===tuning.resolution} onClick={()=>setTuning({...tuning,resolution})}>{resolution}</button>)}</div>
 <label>Wave jigginess <output>{tuning.jigginess}%</output><input type="range" aria-label="Wave jigginess" min="0" max="100" value={tuning.jigginess} onChange={e=>setTuning({...tuning,jigginess:+e.target.value})}/></label>
 <label>Wave speed <output>{tuning.waveSpeed}×</output><input type="range" aria-label="Wave speed" min=".25" max="3" step=".05" value={tuning.waveSpeed} onChange={e=>setTuning({...tuning,waveSpeed:+e.target.value})}/></label>
 <button onClick={()=>setTuning(defaults)}>Reset</button></fieldset></div></details>;
}

