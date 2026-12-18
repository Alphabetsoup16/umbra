import { PYTHON } from "./runtime.mjs";
import {spawnSync} from "node:child_process";
import {fileURLToPath} from "node:url";
import {MEMORY_HOME} from "./db.mjs";

import help from "./help.json" with { type: "json" };
export const commands = Object.fromEntries(help.coordinator.map(name => [name, help.commands[name]]));
export function codexThread(){
  const thread=process.env.CODEX_THREAD_ID;
  const validThread= /^[a-f0-9]{8}(?:-[a-f0-9]{4}){3}-[a-f0-9]{12}$/i.test(thread)
    && (!process.env.CODEX_SESSION_ID || process.env.CODEX_SESSION_ID===thread);
  return validThread ? thread : null;
}

export function coordinate(args,cwd=process.cwd(),input=""){
  const file=fileURLToPath(new URL("./coord.py",import.meta.url));
  return spawnSync(PYTHON,["-ISB",file,...args],{
    cwd,input,encoding:"utf8",env:{PATH:"/usr/bin:/bin",HOME:process.env.HOME,UMBRA_HOME:MEMORY_HOME,
         // Forward only a category, never the runner's test name or paths.
         UMBRA_PREDICT:process.env.UMBRA_PREDICT==="off" ? "off" :
           (process.env.UMBRA_PREDICT==="test" || process.env.UMBRA_LAB || process.env.NODE_TEST_CONTEXT || process.env.PYTEST_CURRENT_TEST) ? "test" : "",
         ...(args[0]==="check" && process.env.CODEX_THREAD_ID ? {UMBRA_CHECK_THREAD:codexThread() || "unknown-session"} : {}),
         UMBRA_CLI_PID:String(process.pid)},
    timeout:args[0]==="check"?undefined:8000
  });
}
export function notify(root,host,session,event,paths=[],context={}){
  if(!root || session==="unknown-session" || process.env.UMBRA_COORD==="off") return {};
  const result=coordinate(["event","--context","--json","--host",host,"--session",session,"--",event,...paths],root,JSON.stringify(context));
  try {
    const data=JSON.parse(result.stdout);
    if(!data.unavailable) return data;
  } catch {}
  return {guidance:"Umbra coordination unavailable. Check status before editing."};
}
