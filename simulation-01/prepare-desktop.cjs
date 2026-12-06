const fs=require('fs');
const path=require('path');
process.chdir(__dirname);
const mesh='src/components/SignalField.tsx';
let s=fs.readFileSync(mesh,'utf8').replaceAll('\r\n','\n');
s=s.replace('  const tipDotRef',`  const readings = useRef<{time:number; mbps:number}[]>([]);
  useEffect(() => {
    const time = performance.now();
    const recent = readings.current.filter(point => point.time >= time - 60000);
    recent.push({time, mbps:effectiveActive ? effectiveBps / 1e6 : 0});
    readings.current = recent.slice(-512);
  }, [samples, effectiveActive, effectiveBps]);

  const tipDotRef`).replace('0.022 +','0.083 +').replace('0.014 * Math.sin(u * 4.8 + t049 * 0.9)','0.050 * Math.sin(u * 5.4 + t049 * 2.8)').replace('0.008 * Math.cos(u * 7.6 - t033)','0.028 * Math.cos(u * 7.6 - t033 * 2.5)');
const start=s.indexOf('            const realMbps =',s.indexOf('// Update DOM floating tooltip'));const end=s.indexOf('            let tx',start);
s=s.slice(0,start)+`            const age = (1 - clamp(pool.colU[c], 0, 1)) * VISIBLE_SPREAD / SAMPLE_HZ;
            const time = now - age * 1000;
            const records = readings.current;
            const next = records.findIndex(point => point.time >= time);
            const after = records[next < 0 ? records.length - 1 : next];
            const before = records[next < 0 ? records.length - 1 : Math.max(0,next-1)];
            const nearest = before && after && time-before.time < after.time-time ? before : after;
            const measured = nearest && (Math.abs(time-nearest.time) <= 50 || age <= 0.1);
            const fraction = before && after ? clamp((time-before.time)/Math.max(1,after.time-before.time),0,1) : 0;
            const rate = measured ? nearest.mbps : before && after && time >= before.time
              ? before.mbps + fraction*(after.mbps-before.mbps) : 0;
            const source = rate < 0.05 ? "Idle" : measured ? "Measured" : "Interpolated";
            if (tipSpeedRef.current) tipSpeedRef.current.textContent = formatSpeedValue(rate*1e6,s.speedUnit)+" "+speedUnitLabel(s.speedUnit);
            if (tipAgeRef.current) tipAgeRef.current.textContent = age <= 0.1 ? "Now" : "-"+age.toFixed(1)+"s";
            if (tipSourceRef.current) tipSourceRef.current.textContent = source;
            if (tipDotRef.current) tipDotRef.current.style.background = source === "Idle" ? "#64748B" : measured ? "#10B981" : "#19A7CE";

`+s.slice(end);fs.writeFileSync(mesh,s.replace(/(className="vtip-age">\s*)Live/,'$1Now'));

