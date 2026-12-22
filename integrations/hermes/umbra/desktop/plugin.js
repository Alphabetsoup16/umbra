// On-demand, read-only view. One namespaced query per mounted page, no transcript access.
import { host, useValue, useQuery, queryClient, usePluginI18n, ROUTES_AREA, SIDEBAR_NAV_AREA, PALETTE_AREA } from '@hermes/plugin-sdk'
import { createElement as h, useState } from 'react'

const id = 'umbra'
const hosts = ['codex','antigravity','hermes','claude']
const tabs = ['decisions','activity','learning','intuition','performance']
const locales = {en:{
  title:'Umbra', open:'Open Umbra', refresh:'Refresh', loading:'Reading local predictions…',
  error:'Could not read Umbra. Check the local plugin and run umbra predict --dashboard --json to verify CLI support.',
  local:'Open Umbra from a local profile with the plugin enabled.', empty:'No Umbra history yet. Work in a connected project to collect observations.',
  intuition:'Intuition', learning:'Learning', activity:'Activity', performance:'Performance',
  codex:'Codex', antigravity:'Antigravity', hermes:'Hermes', claude:'Claude Code',
  paused:'Paused', automatic:'Automatic hints configured', shadow:'Shadow mode',
  scope:'All local projects · Rolling 7 days', limited:'Showing the latest 10,000 events only.',
  skipped:n=>n+' unsupported records omitted from scoring.',
  captured:at=>'Snapshot · '+new Date(at*1000).toLocaleString(),
  decisions:'Decisions', unknownMode:'History only', historyLimit:'Review covers up to 500 recent checkpoints.',
  schema:'Database definitions', delivery:'Build and deployment', dependencies:'Dependency files',
  tests:'Tests and fixtures', docs:'Documentation', other:'Other changes',
  schemaAsk:'Can an existing database upgrade and recover safely?',
  deliveryAsk:'Did the change alter release steps, permissions or where code runs?',
  dependenciesAsk:'Did a version, install script or package source change?',
  testsAsk:'Do the assertions still protect the behavior you care about?',
  docsAsk:'Do the instructions still match the released behavior?',
  otherAsk:'What behavior changed, and which check would catch a regression?',
  decisionTitle:'Changes worth reviewing', noTurns:'No changed checkpoints in this snapshot. Tool activity alone cannot identify what changed.',
  trace:(n,turn,at)=>n+' checkpoint'+(n===1?'':'s')+' · Latest turn '+turn+' · '+new Date(at*1000).toLocaleString(),
  rationale:'Categories come from filenames in worktree snapshots. A checkpoint can appear in several groups. It does not prove who chose a change or why.',
  inspectTurn:'Match the turn and time locally with umbra checkpoints --all. Review the matching diff before accepting a change.',
  alongside:items=>'In the same checkpoint · '+items, checks:'Check evidence', passed:'Passed', failed:'Failed', inconclusive:'Inconclusive',
  unverified:'No check outcomes recorded for this client. Tests may have run outside Umbra.',
  scopeWarning:'These checks span projects. A pass does not establish coverage of an individual change.',
  checkTime:(n,at)=>n+' · Latest '+new Date(at*1000).toLocaleString(),
  switchCount:(hit,total)=>'Umbra anticipated '+hit+' of '+total+' changes in action.',
  noSwitch:'No scored action changes yet.',
  advantage:n=>n===0?'Umbra tied the repeat baseline.':Math.abs(n)+(n>0?' more':' fewer')+' correct than repeating the last action.',
  sample:n=>'Based on '+n+' matched trials. Small samples can swing quickly.',
  changes:'Changes anticipated',
  emptyAgent:'No events from this client in the snapshot.', unknown:'No graded examples yet.',
  next:'Next action · 30 seconds', workflow:'Workflow · 5 minutes', session:'Session · 1 hour',
  preview:'CLI previews at capture', history:'Settled forecasts', horizonNote:'A longer forecast can match any of several later actions. Use Performance to compare models on the same next actions.', noPicks:'No recent CLI preview. Unseen forecasts stay hidden to keep scoring blind.',
  silent:'Live forecasts are hidden while automatic hints are off.',
  previewNote:'Latest stream for this client across projects. Forecasts can expire or change after capture. Refresh for a new snapshot.',
  scoreNote:'Only scored events with an actual change count here.',
  activityNote:'Observed operations, including events with assistance. This is a history, not a list of running processes.',
  inspect:'Inspect',search:'Search',edit:'Edit',attempt:'Attempt',check:'Check',
  direct:'Direct request events', linked:'Linked events', instruction:'Instructions', correction:'Corrections',
  learningNote:'Only direct request signals count here. Authorship is unverified. Linked context stays separate. These signals never grant permission.',
  noSignals:'No direct preference signals recorded.', local_only:'Keep local',read_only:'Read only',
  ask_before_changes:'Ask before changes',verify_late:'Verify at the end',minimal_dependencies:'Minimize dependencies',
  selected:'Umbra selection', raw:'Original forecast', repeat:'Repeat last action', common:'Most common',
  memory:'Memory',linear:'Linear',neural:'Neural', exposed:'Exposed events excluded from scoring',
  same:'Same 30-second trials for every row. The GRU is evaluated separately in replay.',
  observed:at=>'Last seen · '+new Date(at*1000).toLocaleString(),
  ratio:(n,d)=>d ? n+' of '+d : '—'
}}
const accent='var(--ui-accent)', line='1px solid var(--ui-stroke-secondary)'
const secondary={color:'var(--ui-text-secondary)',fontSize:13,lineHeight:1.55}
const flex={display:'flex',flexWrap:'wrap',alignItems:'center',gap:8}
const spread={...flex,justifyContent:'space-between'}
const grid={display:'grid',gridTemplateColumns:'repeat(auto-fit,minmax(min(100%,150px),1fr))',gap:10}
const frame={border:line,borderRadius:14,padding:16,minWidth:0}
const tint='color-mix(in srgb, var(--ui-accent) 10%, transparent)'
const heading={fontSize:17,fontWeight:650,margin:0}
const note=text=>h('p',{style:secondary},text)
const button=(text,click,active,disabled=false)=>h('button',{key:text,type:'button',onClick:click,disabled,
  'aria-pressed':active,style:{border:line,borderRadius:9,padding:'7px 12px',cursor:'pointer',
    background:active?'color-mix(in srgb, var(--ui-accent) 13%, transparent)':'transparent',
    fontWeight:active?650:450}},text)
const tile=(label,value,featured=false)=>h('div',{key:label,style:featured?{...frame,background:tint}:frame},h('div',{style:secondary},label),
  h('strong',{style:{fontSize:20,display:'block',marginTop:5}},value))
const bar=(key,label,value,max,text,highlight)=>h('div',{key,style:{margin:'14px 0'}},
  h('div',{style:spread},h('span',null,label),h('strong',null,text)),
  h('div',{'aria-hidden':true,style:{background:'var(--ui-stroke-secondary)',borderRadius:8,marginTop:6}},
    h('div',{style:{height:7,borderRadius:8,background:accent,opacity:highlight?1:0.55,width:(max?100*value/max:0)+'%'}})))

function Detail({row,tab,t,mode}) {
  if (tab==='decisions') {
    const groups=['schema','delivery','dependencies','tests','other','docs'].filter(k=>row.decisions[k])
    const checks=['failed','inconclusive','passed'].filter(k=>row.checks[k])
    return h('section',null,
      h('h2',{style:heading},t('decisionTitle')),
      groups.length?note(t('rationale')):note(t('noTurns')),
      ...groups.map((k,i)=>{
        const item=row.decisions[k]
        return h('details',{key:k,open:i===0,style:{borderTop:line,padding:'12px 0'}},
          h('summary',{style:{cursor:'pointer',fontWeight:600}},t(k),
            h('span',{style:{...secondary,fontWeight:400,display:'block',marginTop:5}},t('trace',item.count,item.turn,item.latest))),
          h('div',{style:{background:tint,padding:14,borderRadius:10,marginTop:10}},
            h('strong',null,t(k+'Ask')),item.alongside.length>0 && note(t('alongside',item.alongside.map(name=>t(name)).join(', ')))))
      }),
      groups.length>0 && note(t('inspectTurn')),
      h('h2',{style:{...heading,marginTop:20}},t('checks')),
      ...checks.map(k=>h('div',{key:k,style:{...spread,marginTop:9}},h('strong',null,t(k)),
        h('span',{style:secondary},t('checkTime',row.checks[k].count,row.checks[k].latest)))),
      note(t(checks.length?'scopeWarning':'unverified')))
  }
  if (!row.events) return note(t('emptyAgent'))
  if (tab==='learning') {
    const tags=Object.keys(row.signals)
    return h('section',null,h('div',{style:grid},tile(t('direct'),row.direct),tile(t('linked'),row.linked_context ?? Math.max(0,row.linked - (row.boundary_only || 0)))),
      note(t('learningNote')),tags.length ? tags.map(tag=>h('div',{key:tag,style:{...spread,borderTop:line,padding:'12px 0'}},
        h('strong',null,t(tag)),...['instruction','correction'].map(k=>h('span',{key:k},t(k)+' · '+(row.signals[tag][k]??0))))) : note(t('noSignals')))
  }
  if (tab==='activity') {
    const total=Object.values(row.actions).reduce((a,b)=>a+b,0)
    return h('section',null,note(t('observed',row.latest)),...Object.entries(row.actions).sort((a,b)=>b[1]-a[1]).map(([k,n])=>bar(k,t(k),n,total,n,true)),note(t('activityNote')))
  }
  if (tab==='performance') return h('section',null,
    row.graded>0 && h('div',{style:{...frame,background:tint}},
      h('strong',null,t('advantage',row.hits.selected-row.hits.repeat)),
      note(t('sample',row.graded)),row.changes>0?t('switchCount',row.change_hits,row.changes):t('noSwitch')),
    note(t('same')),
    row.graded ? ['selected','repeat','common','raw','memory','linear','neural'].map(k=>
      bar(k,t(k),row.hits[k],row.graded,t('ratio',row.hits[k],row.graded),k==='selected')) : note(t('unknown')),
    note(t('exposed')+' · '+row.exposed))
  return h('section',null,h('h2',{style:{fontWeight:650}},t('preview')),
    mode!=='automatic' ? note(t('silent')) : Object.keys(row.picks).length ?
      h('div',null,h('div',{style:{...grid,marginTop:12}},...Object.entries(row.picks).map(([k,v])=>tile(t(k),t(v)))),note(t('previewNote'))) : note(t('noPicks')),
    h('h2',{style:{fontWeight:650,marginTop:18}},t('history')),
    ...['next','workflow','session'].map(key=>{
      const [hits,total]=row.horizons[key]??[0,0]
      return bar(key,t(key),hits,total,t('ratio',hits,total),key==='next')
    }),
    note(t('horizonNote')),
    bar('switch',t('changes'),row.change_hits,row.changes,t('ratio',row.change_hits,row.changes),false),note(t('scoreNote')))
}

function Board({data,t}) {
  const lastReview=k=>Math.max(data.agents[k].latest,...Object.values(data.agents[k].decisions).map(d=>d.latest))
  const [agent,setAgent]=useState(()=>hosts.reduce((a,b)=>lastReview(b)>lastReview(a)?b:a))
  const [tab,setTab]=useState('decisions')
  const row=data.agents[agent]
  return h('div',null,h('div',{style:spread},note(t('captured',data.at)),
    h('span',{style:{fontWeight:550,fontSize:12,background:tint,borderRadius:20,padding:'5px 10px'}},t(data.mode==='unknown'?'unknownMode':data.mode))),
    data.history_limited && note(t('historyLimit')),data.limited && note(t('limited')),data.skipped>0 && note(t('skipped',data.skipped)),
    h('div',{style:{...flex,margin:'15px 0'}},...hosts.map(k=>button(t(k),()=>setAgent(k),k===agent))),
    h('div',{style:{...flex,margin:'20px 0 12px'}},...tabs.map(k=>button(t(k),()=>setTab(k),k===tab))),
    h('div',{key:agent,style:frame,'aria-live':'polite'},h(Detail,{row,tab,t,mode:data.mode})))
}

export default {
  id,name:'Umbra',defaultEnabled:false,
  register(ctx) {
    ctx.i18n.register(locales)
    const root=[id,ctx.source]
    let disposed=false
    function Page() {
      const t=usePluginI18n(id)
      const connection=useValue(host.state.connectionId)
      const profile=useValue(host.state.profile)
      const current=()=>!disposed && Boolean(profile) && host.state.connectionId.get()===connection && host.state.profile.get()===profile
      const query=useQuery({queryKey:[...root,connection,profile],enabled:current(),retry:false,
        gcTime:0,placeholderData:undefined,refetchOnWindowFocus:false,refetchOnReconnect:false,
        queryFn:async()=>{
          const routes=await host.profileRoutes(connection||undefined)
          if(!current() || !routes.some(r=>r.profile===profile && r.mode==='local' && r.targetProfile===profile &&
            (connection ? r.connectionId===connection : r.primary===true))) throw Error('Local route required')
          const value=await ctx.rest('/snapshot',{timeoutMs:3500})
          if(!current()) throw Error('Profile changed')
          if(value?.schema!==1 || !hosts.every(key=>value.agents?.[key])) throw Error('Incompatible dashboard')
          return value
        }})
      return h('main',{style:{height:'100%',overflow:'auto',fontVariantNumeric:'tabular-nums'}},
        h('div',{style:{maxWidth:900,margin:'auto',padding:'clamp(14px,4vw,38px)'}},
          h('div',{style:spread},h('div',null,h('h1',{style:{fontSize:28,fontWeight:700,letterSpacing:'-0.03em',margin:0}},t('title')),note(t('scope'))),
            current() && button(t('refresh'),()=>query.refetch(),undefined,query.isFetching)),
          !current()?note(t('local')):query.isError?note(t('error')):!query.data?note(t('loading')):
            query.data.state==='empty'?note(t('empty')):h(Board,{t,data:query.data},JSON.stringify([connection,profile]))))
    }
    ctx.registerMany([{id:'page',area:ROUTES_AREA,data:{path:'/umbra'},render:()=>h(Page)}])
    let clear
    function labels(){
      clear?.()
      clear=ctx.registerMany([
        {id:'nav',area:SIDEBAR_NAV_AREA,data:{path:'/umbra',label:ctx.i18n.t('title'),codicon:'pulse'}},
        {id:'open',area:PALETTE_AREA,data:{id:'umbra.open',label:ctx.i18n.t('open'),keywords:['predict','forecast','activity','decisions'],run:()=>host.navigate('/umbra')}}])
    }
    labels()
    ctx.i18n.onLocaleChange(labels)
    ctx.onDispose(()=>{disposed=true;void queryClient.cancelQueries({queryKey:root});queryClient.removeQueries({queryKey:root})})
  }
}
