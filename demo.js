
'use strict';
const $=id=>document.getElementById(id);
const scenes=[
 ['Predict','Illustration','A test fails.','What comes next?','Umbra predicts the agent will inspect the code. Choose what it actually does.',''],
 ['Compare','Illustration','The agent inspects.','A match.','Umbra predicted an inspection and got it right. We still don’t know if the read helped fix the test.',''],
 ['Reserve','Agent coordination','Three agents.','One writer.','Codex reserves calc.py to edit it. Antigravity waits its turn. Hermes can still look up a line.','Hermes finds calc.py:1'],
 ['Share','Agent coordination','Three requests.','One test run.','Three agents request the same approved test at the same time. Umbra runs it once and shares the result.','One result for all three agents'],
 ['Review','Agent coordination','Code changes.','Test paused.','The old approval covered the previous code. Review the change before running the shared test again.','Waiting for approval']
];
const alternate=['Compare','Illustration','The agent edits.','A miss.','Umbra predicted an inspection. You chose an edit. The prediction never blocks the agent.',''];
let traces=[];
let step=0,miss=false,running=false,elapsed=0,last=0,frame;
const duration=8500,reduce=matchMedia('(prefers-reduced-motion: reduce)');
const line=(d,c='mint',dash=false)=>'<path d="'+d+'" stroke="var(--'+c+')" stroke-width="2.6" stroke-linecap="round" fill="none" '+(dash?'stroke-dasharray="4 8"':'')+'/>';
const dot=(x,y,c='mint')=>'<circle cx="'+x+'" cy="'+y+'" r="10" fill="var(--night)" stroke="var(--'+c+')" stroke-width="2"/><circle cx="'+x+'" cy="'+y+'" r="4" fill="var(--'+c+')"/>';
const label=(x,y,t,cl='',a='middle')=>'<text x="'+x+'" y="'+y+'" class="'+cl+'" text-anchor="'+a+'">'+t+'</text>';
const box=(x,y,w,t,c='mint')=>'<rect x="'+x+'" y="'+y+'" width="'+w+'" height="48" rx="12" fill="var(--night)" stroke="var(--'+c+')" stroke-width="1.6"/>'+label(x+w/2,y+30,t);
function diagram(){
 let v='<defs><pattern id="grid" width="24" height="24" patternUnits="userSpaceOnUse"><circle cx="12" cy="12" r="1.2" fill="#273751"/></pattern></defs><rect width="640" height="378" fill="url(#grid)"/>';
 const actors=['Codex','Antigravity','Hermes'],ys=[84,187,290];
 if(step<2){
   const low=step===1&&miss;
   v+='<defs><radialGradient id="halo"><stop stop-color="#ffc397" stop-opacity=".25"/><stop offset="1" stop-color="#ffc397" stop-opacity="0"/></radialGradient></defs><circle cx="195" cy="188" r="91" fill="url(#halo)"/><g fill="none" stroke="#ffc397" stroke-opacity=".25"><circle cx="195" cy="188" r="56" stroke-dasharray="2 7"/><circle cx="195" cy="188" r="71" stroke-opacity=".09"/></g>';
   v+=label(25,39,'OBSERVED','hint','start')+label(610,39,'NEXT ACTION','hint','end');
   v+=line('M76 188 H195 C308 188 272 111 390 111 H484','warm',true)+line('M195 188 C308 188 272 267 390 267 H484','slate',true);
   const path=low?'M76 188 H195 C308 188 272 267 390 267 H432':'M76 188 H195 C308 188 272 111 390 111 H432';
   v+=dot(76,188)+label(82,232,'Failed')+dot(195,188,'warm')+label(195,147,'Umbra','maybe');
   v+=box(433,87,163,'Inspect',step===1&&!miss?'mint':'warm')+box(433,243,163,'Edit',low?'mint':'slate');
   v+=label(514,72,'PREDICTED','maybe')+label(514,step===1&&miss?332:177,step===0?'WAITING':miss?'MISS':'MATCH',step===0?'hint':miss?'maybe':'strong');
   v+=line(path,step===0?'warm':'mint').replace('<path','<path class="trace"');
 }else if(step<4){
   v+=label(25,35,'AGENT','hint','start')+label(600,35,step===2?'FILE ACCESS':'TEST RUN','hint','end');
   ys.forEach((y,i)=>{
    const c=i?'blue':'mint';
    v+=label(25,y+6,actors[i],'','start');
    const path=step===2?'M227 '+y+' H401':'M227 '+y+' H246 Q280 '+y+' 302 '+((y+187)/2)+' T376 187 H444';
    v+=line(path,c,step===2&&i===1).replace('<path','<path class="trace"')+dot(227,y,c);
    if(step===2)v+=box(378,y-24,238,['Edits file','Waits','Looks up line'][i],i===1?'warm':c);
   });
   if(step===3)v+=dot(375,187)+box(432,163,169,'1 passed')+label(515,147,'PYTHON','hint')+label(515,247,'1 RESULT','strong');
   v+=label(25,354,step===2?'calc.py reserved':'Same code · same test','hint','start');
 }else{
   v+=label(30,42,'calc.py / double(n)','hint','start')+label(603,42,'NEW COMMIT','maybe','end');
   v+=label(62,112,'−   return n * 2','observer','start')+label(62,157,'+   return n + n','strong','start');
   v+=line('M32 201 H604','rule')+line('M60 270 H345','warm',true).replace('<path','<path class="trace"')+dot(60,270,'blue')+label(60,315,'Old pass','','start');
   v+=line('M345 247 V293 M357 247 V293','warm')+box(372,246,246,'Review change','warm')+label(504,325,'CHECK PAUSED','maybe');
 }
 $('map').innerHTML=v;
 traces=[...document.querySelectorAll('.trace')].map((path,i)=>{
   const id='clip'+i;
   $('map').querySelector('defs').insertAdjacentHTML('beforeend','<clipPath id="'+id+'"><rect y="0" width="640" height="378"/></clipPath>');
   path.setAttribute('clip-path','url(#'+id+')');
   return {path,rect:$(id).firstChild,length:path.getTotalLength()};
 });
 $('map').setAttribute('aria-label',$('story').textContent);
}
const tabs=scenes.map((s,i)=>{
 const b=document.createElement('button');
 b.innerHTML='<i></i>0'+(i+1)+'<span> '+s[0]+'</span>';
 b.setAttribute('aria-label','0'+(i+1)+' '+s[0]);b.onclick=()=>go(i);document.querySelector('.bar').append(b);return b;
});
function draw(){
 const s=step===1&&miss?alternate:scenes[step];
 $('chapter').textContent='0'+(step+1)+' / 05   ·   '+s[1];
 document.querySelector('h3').innerHTML=s[2]+' <em>'+s[3]+'</em>';
 $('story').textContent=s[4];
 $('choices').hidden=step!==0;$('note').textContent=s[5];$('branch').hidden=step!==1;
 $('branch').textContent=miss?'Try Inspect ↗':'Try Edit ↘';
 $('prev').disabled=step===0;$('next').textContent=step===4?'Restart ↺':'Next →';
 tabs.forEach((t,i)=>t.setAttribute('aria-current',i===step?'step':'false'));
 diagram();paint();
}
function paint(){
 const progress=elapsed/duration;
 tabs.forEach((t,i)=>t.firstChild.style.transform='scaleX('+(i<step?1:i>step?0:progress)+')');
 traces.forEach(({path,rect,length},i)=>{
   const f=reduce.matches||!running?1:Math.min(1,Math.max(0,(progress*3.3-i*.13)));
   rect.setAttribute('width',f>=1?640:path.getPointAtLength(length*f).x);
 });
}
function tick(now){
 elapsed+=Math.min(100,now-last);last=now;
 if(elapsed>=duration){
   if(step===4){elapsed=duration;stop();return}
   step++;elapsed=0;draw();
 }
 paint();frame=requestAnimationFrame(tick);
}
function stop(){running=false;cancelAnimationFrame(frame);$('play').textContent=elapsed>=duration?'Replay':'Play';paint()}
function go(i,edit=i===0?false:miss){
 const focus=document.activeElement;
 stop();step=i;elapsed=0;miss=edit;$('play').textContent='Play';draw();
 if(focus=== $('read') || focus=== $('edit'))$('branch').focus({preventScroll:true});
 else if(!focus.getClientRects().length || focus.disabled)tabs[i].focus({preventScroll:true});
}
$('read').onclick=()=>go(1,false);
$('edit').onclick=()=>go(1,true);
$('branch').onclick=()=>{stop();miss=!miss;elapsed=0;draw()};
$('prev').onclick=()=>go(Math.max(0,step-1));$('next').onclick=()=>go((step+1)%5);
$('play').onclick=()=>{
 if(running){stop();return}
 if(elapsed>=duration)go(0);
 running=true;last=performance.now();$('play').textContent='Pause';paint();frame=requestAnimationFrame(tick);
};
$('demo').addEventListener('keydown',e=>{
 if(e.altKey||e.ctrlKey||e.metaKey)return;
 if(['ArrowRight','ArrowLeft'].includes(e.key))e.preventDefault();
 if(e.key==='ArrowRight')$('next').click();
 if(e.key==='ArrowLeft')$('prev').click();
});
document.addEventListener('visibilitychange',()=>{if(document.hidden&&running)stop()});
for(const el of document.querySelectorAll('figure,.bar,.controls nav'))el.hidden=false;
draw();
if(navigator.clipboard){
 const copy=$('copy');
 copy.hidden=false;
 let timeout;
 copy.onclick=async()=>{
   try{
     await navigator.clipboard.writeText($('cmd').textContent);
     copy.textContent='Copied ✓';
   }catch{
     const range=document.createRange();
     range.selectNodeContents($('cmd'));
     getSelection().removeAllRanges();
     getSelection().addRange(range);
     copy.textContent='Select and copy';
   }
   clearTimeout(timeout);
   timeout=setTimeout(()=>copy.textContent='Copy commands',2200);
 };
}
