//! `omg cli-schema` — machine-readable *command* contract for agents.
//! (The device desired-state schema lives at `omg config schema` —
//! `crate::config`.)
//!
//! Argument lists are introspected from the same `clap` definitions that
//! execute (`Cli::command()`), so a renamed/added flag cannot drift from
//! the schema. Protocol-level detail clap cannot express (write flag,
//! target device family, output shape, numeric bounds) lives in the small
//! tables below; `#[cfg(test)]` asserts every table entry resolves to a
//! real command/argument and every command path produces a schema.

use clap::{value_parser, Arg, ArgAction, Command, CommandFactory};
use serde_json::{json, Value};

use crate::Cli;

/// The fully-built clap command tree (global args propagated).
pub(crate) fn root_command() -> Command {
    let mut cmd = Cli::command();
    cmd.build();
    cmd
}

/// Every executable command path, e.g. `["kb", "keys", "set"]`.
pub(crate) fn command_paths() -> Vec<Vec<String>> {
    fn walk(cmd: &Command, prefix: &mut Vec<String>, out: &mut Vec<Vec<String>>) {
        for sub in cmd.get_subcommands() {
            // Clap's auto-generated `help` pseudo-commands are not
            // executable leaves and must not pollute the agent contract.
            if sub.get_name() == "help" {
                continue;
            }
            prefix.push(sub.get_name().to_string());
            if sub.get_subcommands().next().is_none() {
                out.push(prefix.clone());
            } else {
                walk(sub, prefix, out);
            }
            prefix.pop();
        }
    }
    let root = root_command();
    let mut out = Vec::new();
    walk(&root, &mut Vec::new(), &mut out);
    out
}

/// Resolve a command path (e.g. `["kb916","set","key"]`) to its clap
/// `Command`. Returns `None` for unknown paths and non-leaf commands.
pub(crate) fn find_command(path: &[String]) -> Option<Command> {
    if path.iter().any(|seg| seg == "help") {
        return None;
    }
    let mut cmd = root_command();
    for seg in path {
        cmd = cmd.find_subcommand(seg)?.clone();
    }
    if cmd.get_subcommands().next().is_some() {
        return None;
    }
    Some(cmd)
}

/// `true` when the command mutates device state (it accepts `--yes`).
pub(crate) fn is_write_path(path: &[String]) -> bool {
    find_command(path).is_some_and(|cmd| {
        cmd.get_arguments()
            .any(|a| a.get_long() == Some("yes") || a.get_id().as_str() == "yes")
    })
}

/// Commands with their own richer `--dry-run` implementation; the global
/// dry-run preview must not shadow them.
pub(crate) fn has_native_dry_run(path: &[String]) -> bool {
    matches!(
        path,
        [a, b] if (a == "profile" && b == "import")
            || (a == "plan" && (b == "apply" || b == "rollback"))
            || (a == "config" && (b == "apply" || b == "rollback"))
    )
}

/// `true` when the command mutates local file/state even though it is
/// not a device write (no `--yes`): profile export writes its file,
/// plan create/validate write the plan store, runtime stop writes the
/// stop-request. `diagnose` only mutates with `--output`, which the
/// caller checks in argv (see `is_state_write_path`).
pub(crate) fn is_state_write_path(path: &[String]) -> bool {
    if path == ["man"] {
        // Only --output writes; classified as state-write so the
        // global --dry-run previews instead of writing pages.
        return true;
    }
    matches!(
        path,
        [a, b] if (a == "profile" && b == "export")
            || (a == "plan" && (b == "create" || b == "validate"))
            || (a == "runtime" && (b == "stop" || b == "status"))
    )
}

/// Any mutation at all: device write (`--yes`) or local state write.
/// Global `--dry-run` intercepts both.
pub(crate) fn is_mutating_path(path: &[String]) -> bool {
    is_write_path(path) || is_state_write_path(path)
}

// ── per-command metadata clap cannot express ──────────────────────────

/// Device/protocol family a command path drives. `all_supported` means
/// it iterates whatever is connected; `none` means offline/no device.
/// Every real top-level command is mapped — the test below asserts no
/// leaf resolves to `unknown`, so a new command group must be added here.
fn device_family(path: &[String]) -> &'static str {
    let segs: Vec<&str> = path.iter().map(String::as_str).collect();
    match segs.as_slice() {
        ["kb", ..] => "he_keyboard_v2",
        ["kb916", ..] | ["runtime", ..] => "khub916",
        ["mouse", ..] => "compx_mouse",
        // Desired-state config reads/writes the khub916 wired path;
        // schema/validate are offline.
        ["config", "schema"] | ["config", "validate"] => "none",
        ["config", ..] => "khub916",
        // Foreground profile switching drives the HE keyboard only.
        ["profile", "watch"] => "he_keyboard_v2",
        ["profile", ..]
        | ["devices"]
        | ["diagnose"]
        | ["probe"]
        | ["device", ..]
        | ["plan", ..] => "all_supported",
        ["cli-schema"] | ["completions"] | ["man"] | ["mcp-manifest"] => "none",
        _ => "unknown",
    }
}

/// JSON output description for every leaf command. Keyed by full
/// command path; the test below asserts complete coverage.
const OUTPUT_NOTES: &[(&[&str], &str)] = &[
    (
        &["devices"],
        "JSON array of DeviceInfo {path,vid,pid,product,manufacturer,usage_page,usage,kind}",
    ),
    (
        &["probe"],
        "{devices:[{device,kind_label,protocol:{…per-protocol reads…}}]}",
    ),
    (
        &["diagnose"],
        "{filter,exit_code,counts:{total,supported,unsupported,near_miss,unknown},collections:[{vid,pid,vid_pid,usage_page,usage,product,manufacturer,interface_number,release_number,kind,kind_label,status,notes}],note} — enumeration only, no path/serial; exit 0 supported matched / 2 no match / 3 only unsupported or near-miss",
    ),
    (
        &["kb", "info"],
        "{device,info:{firmware,pcb,build_time,protocol,board_id}}",
    ),
    (
        &["kb", "layout"],
        "{device,layer:0,keys:[{row,col,x,y,size,w,h,keycode,label}]}",
    ),
    (
        &["kb", "keys", "get"],
        "--row --col: {device,layer,row,col,keycode,label}; --row: {device,layer,row,keys:[{col,code,label}]}; else {device,layer,rows:[{row,keys:[{col,code,label}]}]}",
    ),
    (
        &["kb916", "info"],
        "{device,info:{…identity,firmware…}}",
    ),
    (
        &["kb916", "keys"],
        "{device,arg,layer,system,count,keys:[{index,value,label,decoded}]}",
    ),
    (
        &["kb916", "doctor", "fn"],
        "{device,model,layout,fn_doctor:{fnArg,baseArg,slotCount,dead:[…],opaque:[…],fnKey:{…},intact,summary}}",
    ),
    (
        &["mouse", "info"],
        "{device,identity:{…},online:bool}",
    ),
    (
        &["mouse", "config"],
        "{device,config:{…decoded flash map…}}",
    ),
    (
        &["profile", "export"],
        "stdout {file,devices:[{protocol,vid_pid,profiles,error,note}]} and writes profile JSON file (schema v1); human text only when no device",
    ),
    (
        &["profile", "import"],
        "{file,dry_run,results:[{device,status,partial,backup,changes,notes,sections:[{section,status,detail,changed,verified,incomplete}],verified}]} — per-device apply report; candidates consumed per entry, ambiguity requires --device, incomplete pre-import backup aborts before writes, khub916 wired sections apply individually (system args 4-7 never written, malformed/opaque section aborts that section), partial/unverified exits 1, all-skipped unsupported exits 3, all-no-device exits 2",
    ),
    (
        &["device", "list"],
        "{schema_version,kind:omg.device.catalog,source,families:[{kind,kind_label,protocol,transport,wired,wireless,match,capabilities}]}",
    ),
    (
        &["device", "inspect"],
        "{devices:[{device:{path,vid_pid,kind,kind_label,protocol,product,manufacturer,usage_page,usage},capabilities,probe:{device,kind_label,protocol}}]}",
    ),
    (
        &["device", "capabilities"],
        "{devices:[{device:{path,vid_pid,kind,kind_label,protocol,product,manufacturer,usage_page,usage},capabilities}]}",
    ),
    (
        &["device", "status"],
        "{connected,count,devices:[{path,vid_pid,kind,kind_label,protocol,product,manufacturer,usage_page,usage}]}",
    ),
    (
        &["kb916", "light", "effect", "validate"],
        "{valid,name,leds,duration,loops,layers:[name],color_balance:{r,g,b}} — offline, no device",
    ),
    (
        &["kb916", "light", "effect", "render"],
        "{name,leds,at,local_time,duration,loops,color_balance,colors:[#rrggbb]} — offline grid geometry, gain applied",
    ),
    (
        &["kb916", "light", "effect", "list"],
        "{effects:[{id,name,description,params:[{id,name,description,kind,…bounds/default}]}]} — offline registry",
    ),
    (
        &["kb916", "light", "effect", "play"],
        "{device,event:effect_play_done,name,frames_sent,frames_suppressed,frames_flash_limited,elapsed_s,stopped_by,stream_error,restore,restored} — cmd-8 via snapshot/restore pump, requires --yes",
    ),
    (
        &["kb916", "light", "script", "validate"],
        "{valid,kind:frame|key,leds:126} — offline sandboxed Rhai compile+sample, no device",
    ),
    (
        &["kb916", "light", "script", "render"],
        "{kind:frame|key,leds:126,at,colors:[#rrggbb]} — offline grid geometry",
    ),
    (
        &["kb916", "light", "script", "play"],
        "{device,event:script_play_done,kind,frames_sent,frames_suppressed,frames_flash_limited,elapsed_s,stopped_by,stream_error,hot_reloads,hot_reload_errors,last_hot_reload_error,restore,restored} — cmd-8 via snapshot/restore pump, hot reload, requires --yes; script runtime error stops stream and restores",
    ),
    (
        &["kb", "keys", "set"],
        "{device,…,verified} — read-back verified write report; requires --yes",
    ),
    (
        &["kb", "keys", "set-row"],
        "{device,…,verified} — read-back verified write report; requires --yes",
    ),
    (
        &["kb", "keys", "default"],
        "{device,system,func,row,keys:[{col,code,label}]} — factory-default keymap read (no write)",
    ),
    (
        &["kb", "hk", "get"],
        "{device,row,col,requested_mode,config:{…}}",
    ),
    (
        &["kb", "hk", "set"],
        "{device,row,col,change,expected,echoes,actual,verified} — requires --yes",
    ),
    (
        &["kb", "macro", "list"],
        "{device,space,macros:[{id,valid,act_num,rep_num,mode}|{id,error}]}",
    ),
    (
        &["kb", "macro", "get"],
        "{device,macro,pages:[{offset,actions:[{status,delay,keycode,label}]}],truncated}",
    ),
    (
        &["kb", "macro", "set"],
        "{device,…,verified} — read-back verified write report; requires --yes",
    ),
    (
        &["kb", "live"],
        "{device,row,keys:[{col,travel_mm,actuated}]} — one live travel sample (streams with --watch)",
    ),
    (
        &["kb", "profile", "get"],
        "{device,count,active,name:null,name_supported:false}",
    ),
    (
        &["kb", "profile", "set"],
        "{device,profile,verified} — requires --yes",
    ),
    (
        &["kb", "polling", "get"],
        "{device,current_id,current,supported_ids,supported}",
    ),
    (
        &["kb", "polling", "set"],
        "{device,rate,verified} — keyboard restarts; verified may be null/unverified; requires --yes",
    ),
    (
        &["kb", "os", "get"],
        "{device,os,os_id}",
    ),
    (
        &["kb", "os", "set"],
        "{device,…,verified} — read-back verified write report; requires --yes",
    ),
    (
        &["kb", "perf", "get"],
        "{device,row,col,perf:{mode,actuation/deadzone fields,max_travel_mm,…}}",
    ),
    (
        &["kb", "perf", "set"],
        "{device,row,col,change,expected:{perf},actual:{perf},verified} — requires --yes",
    ),
    (
        &["kb", "perf", "set-all"],
        "{device,keys,written,verified:bool,verified_count,failures:[{row,col,stage,error}],mode,actuation} — requires --yes; exit 1 unless every key verified",
    ),
    (
        &["kb", "light", "get"],
        "{device,area,lighting:{on,mode,brightness,speed,direction,color_index},palette:[#rrggbb]}",
    ),
    (
        &["kb", "light", "set"],
        "{device,area,before,expected,actual,verified} — requires --yes",
    ),
    (
        &["kb", "light", "palette", "get"],
        "{device,area,palette:[{hex,r,g,b}]}",
    ),
    (
        &["kb", "light", "palette", "set"],
        "{device,area,change,expected:[#rrggbb],actual:[#rrggbb],verified} — requires --yes",
    ),
    (
        &["kb", "lighting-areas"],
        "{device,areas:[{index,effects}]}",
    ),
    (
        &["kb", "rt-precision"],
        "{device,rt_precision_mm}",
    ),
    (
        &["kb", "light-sleep", "get"],
        "{device,light_sleep_minutes}",
    ),
    (
        &["kb", "light-sleep", "set"],
        "{device,…,verified} — read-back verified write report; requires --yes",
    ),
    (
        &["kb", "calibration", "start"],
        "{device,change,sent:true,verified:null|false} — device operation; requires --yes; NoAnswer = sent but unverified, exit 1",
    ),
    (
        &["kb", "calibration", "stop"],
        "{device,change,sent:true,verified:null|false} — device operation; requires --yes; NoAnswer = sent but unverified, exit 1",
    ),
    (
        &["kb", "travel-matrix"],
        "{device,board_id,exact_known_board,scale,travel_matrix_um} — SparkPlayJoy read-only; --watch streams JSONL",
    ),
    (
        &["kb916", "profile", "get"],
        "{device,profile:{bytes,light_mode,sleep_seconds,hex}}",
    ),
    (
        &["kb916", "power"],
        "{device,power:{percent,flags}}",
    ),
    (
        &["kb916", "light-colors", "get"],
        "{device,count,colors:[{index,pos,r,g,b,hex}]}",
    ),
    (
        &["kb916", "light-data"],
        "{device,bytes,hex} — raw per-mode light colour blob",
    ),
    (
        &["kb916", "macro", "list"],
        "{device,region_bytes,free_bytes,count,macros:[{index,name,steps}]}",
    ),
    (
        &["kb916", "macro", "get"],
        "{index,name,steps:[{action,delay_ms,key,usage,kind}]} — no device field",
    ),
    (
        &["kb916", "macro", "set"],
        "{device,change,command,verified} — requires --yes; with --key a second bind report doc follows",
    ),
    (
        &["kb916", "macro", "bind"],
        "{device,change,command,verified} — read-back verified; requires --yes",
    ),
    (
        &["kb916", "macro", "delete"],
        "{device,change,command,verified} — read-back verified; requires --yes",
    ),
    (
        &["kb916", "macro", "unbind"],
        "{device,change,command,verified} — read-back verified; requires --yes",
    ),
    (
        &["kb916", "screen", "info"],
        "{device,info,catalog_topology,screen_interfaces,wire_format,readback,hardware_verified:false} — read-only",
    ),
    (
        &["kb916", "screen", "plan"],
        "{plan:{width,height,frames,interval_ms,frame_bytes,chunks_per_frame,total_chunks,limits,hardware_verified:false},screen_interfaces} — offline, no write",
    ),
    (
        &["kb916", "screen", "push"],
        "{error:{code:unsupported,message}} — refused, exit 3 (no read-back path)",
    ),
    (
        &["kb916", "screen", "clock"],
        "{error:{code:unsupported,message}} — refused, exit 3 (no read-back path)",
    ),
    (
        &["kb916", "light", "get"],
        "{device,light:{mode,mode_name,speed,brightness,color_model,…}|null,light_data:{bytes,groups,…},custom_colors:{count,non_black,colors},modes:[…]}",
    ),
    (
        &["kb916", "light", "apply"],
        "{device,change:{mode,speed,brightness,color_model,custom_colors,group_color},steps:[{step,command,verified}],verified} — requires --yes",
    ),
    (
        &["kb916", "light", "stream"],
        "{device,event:stream_done,frames_sent,frames_suppressed,frames_flash_limited,elapsed_s,stopped_by,stream_error,restore:[{step,command,verified}],restored} — cmd-8, fps<=30, requires --yes",
    ),
    (
        &["kb916", "light", "gif"],
        "{device,event:stream_done,source:{file,clip},frames_sent,frames_suppressed,frames_flash_limited,elapsed_s,stopped_by,stream_error,restore,restored} — cmd-8, fps<=30, requires --yes",
    ),
    (
        &["kb916", "light", "music"],
        "{device,event:music_done,source,audio,sample_rate,frames_sent,frames_suppressed,frames_flash_limited,analyses,beats,bpm,elapsed_s,stopped_by,stream_error,restore,restored} — cmd-8, fps<=30, requires --yes",
    ),
    (
        &["kb916", "light", "pixel-art"],
        "{device,event:pixelart_done,frames_sent,frames_suppressed,frames_flash_limited,elapsed_s,stopped_by,stream_error,restore,restored} — cmd-8, requires --yes",
    ),
    (
        &["kb916", "adv", "list"],
        "{device,blob_bytes,history:{socd,mt,tgl},bindings:[{index,pos,kind,slot,value,detail,payload}]}",
    ),
    (
        &["kb916", "adv", "get"],
        "{index,pos,kind,slot,value,detail,payload} — no device field",
    ),
    (
        &["kb916", "adv", "set", "mt"],
        "{device,change,writes:[{command,verified},{command,verified}]} — no top-level verified; requires --yes",
    ),
    (
        &["kb916", "adv", "set", "socd"],
        "{device,change,writes:[{command,verified},{command,verified}]} — no top-level verified; requires --yes",
    ),
    (
        &["kb916", "adv", "set", "tgl"],
        "{device,change,writes:[{command,verified},{command,verified}]} — no top-level verified; requires --yes",
    ),
    (
        &["kb916", "reset"],
        "{device,event:reset_sent,kind,verified:false,note} — fire-and-forget, requires --yes",
    ),
    (
        &["kb916", "wireless"],
        "{error:{code:unsupported,message}} — refused, exit 3; transport code-verified only",
    ),
    (
        &["kb916", "set", "key"],
        "{device,change,command,verified} — read-back verified; requires --yes",
    ),
    (
        &["kb916", "set", "keymap"],
        "{device,change,command,verified} — read-back verified; requires --yes",
    ),
    (
        &["kb916", "set", "sleep"],
        "{device,change,command,verified} — read-back verified; requires --yes",
    ),
    (
        &["kb916", "set", "light-mode"],
        "{device,change,command,verified} — read-back verified; requires --yes",
    ),
    (
        &["kb916", "set", "light-color"],
        "{device,change,command,verified} — read-back verified; requires --yes",
    ),
    (
        &["mouse", "battery"],
        "{device,battery:{percent,charging,…}}",
    ),
    (
        &["mouse", "fw"],
        "{device,mouse_firmware,receiver_firmware} — receiver null when wired",
    ),
    (
        &["profile", "watch"],
        "JSONL events: {event:watching,mode,profiles?} then {event:app,name,bundle_id,profile,…applied/verified} per foreground-app change; --apply requires --yes (HE only, macOS)",
    ),
    (
        &["config", "schema"],
        "JSON Schema (Draft 2020-12) document for desired-state config — offline",
    ),
    (
        &["config", "validate"],
        "{file,valid,errors:[…]} — offline; exit 1 when invalid; note: human valid line precedes JSON on stdout",
    ),
    (
        &["config", "apply"],
        "dry-run {file,dry_run,device,plan_hash,sections:[{section,status,detail}]}; applied {file,applied,id,device,plan_hash,status,results:[{section,status,detail}]} — write requires --yes --approve <plan_hash>",
    ),
    (
        &["config", "get"],
        "{schema_version:1,device:{protocol,vid,pid,usage_page},keymap[,settings][,lighting][,macros]} — always JSON, read from connected khub916",
    ),
    (
        &["config", "diff"],
        "JSON array of leaf diffs [{path,doc,device}] — desired vs live khub916 state; exit 1 on differences",
    ),
    (
        &["config", "verify"],
        "{file,schema_valid,converged,diffs:[{path,doc,device}],not_applied:[{section,reason}]} — exit 0 only when converged",
    ),
    (
        &["config", "rollback"],
        "without --yes prints rollback plan (exit 1 if snapshot invalid); with --yes validates whole snapshot first, restores, journals {id,status:rolled_back|partial|failed,results} to file and prints it with --json; empty/invalid snapshot is never rolled_back",
    ),
    (
        &["plan", "create"],
        "{id,path,valid,steps:[{index,op,status,…}],summary,note}",
    ),
    (
        &["plan", "inspect"],
        "{kind:omg.plan,schema,id,created_at,name,device,source,status,plan,validation[,journal][,snapshots]} — always JSON",
    ),
    (
        &["plan", "validate"],
        "{id,ok,summary,steps:[{index,op,status,…}]} — includes device checks",
    ),
    (
        &["plan", "apply"],
        "dry-run {dry_run,id,steps:[{step,op,risk,writes,status,device,sections,argv}],note}; applied {id,status,steps:[{…,exit_code,verified}],landed,unverified,generation,journal,snapshots,note} — snapshots captured+persisted atomically before first step, fresh generation per apply, stops on failed/unverified/non-zero exit, writes without rollback coverage refused at validation; requires --yes",
    ),
    (
        &["plan", "rollback"],
        "dry-run {dry_run,id,rollback:[{restore,argv}|{skipped,reason}]}; applied {id,status:rolled-back|rollback-partial,results:[{…,exit_code,verified}],note} — rolled-back only when every restore succeeded; skipped/unverified/empty is partial exit 1; requires --yes",
    ),
    (
        &["runtime", "schema"],
        "{kind:omg.runtime.schema,version,classification,spec,capability,lifecycle,sessions:[{kind,description,fields,example}],notes} — always JSON, offline",
    ),
    (
        &["runtime", "start"],
        "without --yes: {kind:omg.runtime.plan,started:false,approval_required,writes,target,risk,duration_s,session}; with --yes: session report {device,event,frames_sent,restore,restored,…}",
    ),
    (
        &["runtime", "status"],
        "{kind:omg.runtime.status,status:running|stopped,pid,session,started_at|last}",
    ),
    (
        &["runtime", "stop"],
        "{kind:omg.runtime.stop,status:stopping|stopped,pid,session,note}",
    ),
    (
        &["runtime", "foreground"],
        "without --yes: {kind:omg.runtime.foreground.plan,started:false,approval_required,platform,poll_ms,hold_ms,fps,default,profiles:[{name,exe,effect}]}; with --yes: {device,event:foreground_done,frames_sent,frames_suppressed,frames_flash_limited,elapsed_s,stopped_by,stream_error,switches:[{profile,exe,at_s}],poll_errors,restore,restored} — exact exe match, debounced, Wayland unsupported exit 3, requires --yes to stream",
    ),
    (
        &["mouse", "set", "polling"],
        "{device,change,expected,actual,verified} — read-back verified write report; requires --yes",
    ),
    (
        &["mouse", "set", "dpi"],
        "{device,change,expected,actual,verified} — read-back verified write report; requires --yes",
    ),
    (
        &["mouse", "set", "dpi-color"],
        "{device,change,expected,actual,verified} — read-back verified write report; requires --yes",
    ),
    (
        &["mouse", "set", "stages"],
        "{device,change,expected,actual,verified} — read-back verified write report; requires --yes",
    ),
    (
        &["mouse", "set", "stage"],
        "{device,change,expected,actual,verified} — read-back verified write report; requires --yes",
    ),
    (
        &["mouse", "set", "lod"],
        "{device,change,expected,actual,verified} — read-back verified write report; requires --yes",
    ),
    (
        &["mouse", "set", "debounce"],
        "{device,change,expected,actual,verified} — read-back verified write report; requires --yes",
    ),
    (
        &["mouse", "set", "motion-sync"],
        "{device,change,expected,actual,verified} — read-back verified write report; requires --yes",
    ),
    (
        &["mouse", "set", "angle-snap"],
        "{device,change,expected,actual,verified} — read-back verified write report; requires --yes",
    ),
    (
        &["mouse", "set", "ripple"],
        "{device,change,expected,actual,verified} — read-back verified write report; requires --yes",
    ),
    (
        &["mouse", "set", "light-off-moving"],
        "{device,change,expected,actual,verified} — read-back verified write report; requires --yes",
    ),
    (
        &["mouse", "set", "sleep"],
        "{device,change,expected,actual,verified} — read-back verified write report; requires --yes",
    ),
    (
        &["mouse", "set", "sensor-mode"],
        "{device,change,expected,actual,verified} — read-back verified write report; requires --yes",
    ),
    (
        &["mouse", "set", "button"],
        "{device,change,expected,actual,verified} — read-back verified write report; requires --yes",
    ),
    (
        &["mouse", "set", "light", "on"],
        "{device,change,expected,actual,verified} — read-back verified write report; requires --yes",
    ),
    (
        &["mouse", "set", "light", "off"],
        "{device,change,expected,actual,verified} — read-back verified write report; requires --yes",
    ),
    (
        &["mouse", "set", "light", "mode"],
        "{device,change,expected,actual,verified} — read-back verified write report; requires --yes",
    ),
    (
        &["mouse", "set", "light", "color"],
        "{device,change,expected,actual,verified} — read-back verified write report; requires --yes",
    ),
    (
        &["mouse", "set", "light", "speed"],
        "{device,change,expected,actual,verified} — read-back verified write report; requires --yes",
    ),
    (
        &["mouse", "set", "light", "brightness"],
        "{device,change,expected,actual,verified} — read-back verified write report; requires --yes",
    ),
    (
        &["completions"],
        "shell completion script on stdout (bash|elvish|fish|powershell|zsh) — offline, not JSON",
    ),
    (
        &["man"],
        "roff man page on stdout, or with --output DIR one .1 page per command written into DIR — offline",
    ),
    (
        &["mcp-manifest"],
        "{schema_version,kind:omg.mcp.manifest,server,tools:[{name,command,description,inputSchema,annotations:{readOnlyHint,destructiveHint},approval}]} — always JSON, offline",
    ),
    (
        &["cli-schema"],
        "no path: {schema_version,kind:omg.schema.index,commands:[{command,writes,device}]}; with path: {schema_version,kind:omg.command,command,description,writes,requires_yes,device,args,output,exit_codes} — always JSON",
    ),
];

fn output_note(path: &[String]) -> Option<&'static str> {
    let segs: Vec<&str> = path.iter().map(String::as_str).collect();
    OUTPUT_NOTES
        .iter()
        .find(|(p, _)| *p == segs.as_slice())
        .map(|(_, n)| *n)
}

/// Human/agent-facing bound or format note for one argument, where clap
/// cannot express it (numeric ranges validated in code, keycode syntax,
/// vendor limits). Keyed by (command path, argument id).
struct ArgNote {
    path: &'static [&'static str],
    arg: &'static str,
    note: &'static str,
}

const ARG_NOTES: &[ArgNote] = &[
    ArgNote { path: &["mouse", "set", "polling"], arg: "hz", note: "Hz; one of 125, 250, 500, 1000, 2000, 4000, 8000" },
    ArgNote { path: &["mouse", "set", "dpi"], arg: "stage", note: "DPI stage index 0..=7" },
    ArgNote { path: &["mouse", "set", "dpi"], arg: "dpi", note: "DPI value; clamped to the sensor range reported by `omg mouse info`" },
    ArgNote { path: &["mouse", "set", "stages"], arg: "n", note: "active DPI stages 1..=8" },
    ArgNote { path: &["mouse", "set", "stage"], arg: "i", note: "active stage index 0..=7" },
    ArgNote { path: &["mouse", "set", "lod"], arg: "v", note: "lift-off distance; valid values depend on the sensor (see `omg mouse info`)" },
    ArgNote { path: &["mouse", "set", "debounce"], arg: "ms", note: "debounce time 0..=15 ms" },
    ArgNote { path: &["mouse", "set", "sleep"], arg: "seconds", note: "one of 10, 30, 60, 120, 180, 300, 600, 900" },
    ArgNote { path: &["mouse", "set", "light", "mode"], arg: "mode", note: "lighting mode 0..=6 (0 off, 1 rainbow, 2 breathing, 3 static, 4 neon, 5 rainbow breathing, 6 static rainbow)" },
    ArgNote { path: &["mouse", "set", "light", "speed"], arg: "v", note: "effect speed 1..=9" },
    ArgNote { path: &["mouse", "set", "light", "brightness"], arg: "v", note: "brightness 1..=9" },
    ArgNote { path: &["mouse", "set", "button"], arg: "slot", note: "button slot 0..=5" },
    ArgNote { path: &["kb", "keys", "set"], arg: "row", note: "matrix row" },
    ArgNote { path: &["kb", "keys", "set"], arg: "col", note: "column 0..=20" },
    ArgNote { path: &["kb", "keys", "set"], arg: "code", note: "keycode: decimal or 0x-hex; 0xF200/0xF203 are blacklisted" },
    ArgNote { path: &["kb", "keys", "set-row"], arg: "codes", note: "exactly 21 keycodes (columns 0..=20); unused columns are 0" },
    ArgNote { path: &["kb", "hk", "set"], arg: "kcs", note: "comma-separated keycodes; count depends on --mode (dks=4, mpt=3, mt/end/socd/rs=2, tgl=1)" },
    ArgNote { path: &["kb", "hk", "set"], arg: "trps", note: "comma-separated raw bytes 0..=255, exactly 4 (dks only)" },
    ArgNote { path: &["kb", "hk", "set"], arg: "dbs", note: "comma-separated deadband mm; dks=2, mpt=3" },
    ArgNote { path: &["kb", "light", "set"], arg: "area", note: "lighting zone index (see `omg kb lighting-areas`)" },
    ArgNote { path: &["kb", "light", "set"], arg: "brightness", note: "0..=100 %" },
    ArgNote { path: &["kb", "light", "set"], arg: "speed", note: "0..=100 %" },
    ArgNote { path: &["kb", "light", "set"], arg: "color", note: "palette colour index 0..=7" },
    ArgNote { path: &["kb", "light", "palette", "set"], arg: "colors", note: "1..=8 colours as #rrggbb" },
    ArgNote { path: &["kb", "perf", "set"], arg: "actuation", note: "mm; >0 and <= switch max travel (3.5 mm UFO, else 3.4 mm)" },
    ArgNote { path: &["kb", "perf", "set"], arg: "dz_press", note: "top deadzone mm, 0..=1.0" },
    ArgNote { path: &["kb", "perf", "set"], arg: "dz_release", note: "bottom deadzone mm, 0..=1.0" },
    ArgNote { path: &["kb", "perf", "set-all"], arg: "dz_press", note: "top deadzone mm, 0..=1.0" },
    ArgNote { path: &["kb", "perf", "set-all"], arg: "dz_release", note: "bottom deadzone mm, 0..=1.0" },
    ArgNote { path: &["kb", "perf", "set-all"], arg: "actuation", note: "mm; >0 and <= switch max travel (3.5 mm UFO, else 3.4 mm)" },
    ArgNote { path: &["kb", "light-sleep", "set"], arg: "minutes", note: "one of 0,1,2,3,5,10,15,20,25,30,45,60,120" },
    ArgNote { path: &["kb", "polling", "set"], arg: "rate", note: "one of 8k, 4k, 2k, 1k, 500, 250, 125" },
    ArgNote { path: &["kb", "macro", "set"], arg: "actions", note: "`delay:keycode[:up|down]` entries, at most 3840 (256 pages); delay is a raw u16" },
    ArgNote { path: &["kb916", "keys"], arg: "layer", note: "layer bits 0-1 of the keymap argument (0..=3)" },
    ArgNote { path: &["kb916", "keys"], arg: "system", note: "system/layout bit (<<2) of the keymap argument (0..=1)" },
    ArgNote { path: &["kb916", "set", "key"], arg: "index", note: "0-based slot of the keymap read-back (vendor pos = 8 + index*4)" },
    ArgNote { path: &["kb916", "set", "key"], arg: "value", note: "raw u32 key value: 0x hex, decimal, or none/empty/- for unassigned (0)" },
    ArgNote { path: &["kb916", "set", "sleep"], arg: "seconds", note: "sleep timeout seconds, profile byte 0..=255" },
    ArgNote { path: &["kb916", "set", "light-mode"], arg: "speed", note: "effect speed 0..=20 (vendor limit; low nibble stored)" },
    ArgNote { path: &["kb916", "set", "light-mode"], arg: "bright", note: "brightness 0..=20 (vendor limit)" },
    ArgNote { path: &["kb916", "set", "light-color"], arg: "index", note: "colour slot index 0..=125" },
    ArgNote { path: &["kb916", "set", "light-color"], arg: "color", note: "#rrggbb or r,g,b" },
    ArgNote { path: &["kb916", "screen", "plan"], arg: "frames", note: "frame count 1..=255 (vendor UI caps at 150)" },
    ArgNote { path: &["kb916", "adv", "get"], arg: "index", note: "0-based keymap slot index" },    ArgNote { path: &["kb916", "light", "effect", "render"], arg: "at", note: "seconds >= 0, finite; wraps when composition loops" },
    ArgNote { path: &["kb916", "light", "effect", "play"], arg: "fps", note: "1..=30; 30 is the verified cmd-8 ceiling, higher refused" },
    ArgNote { path: &["kb916", "light", "script", "render"], arg: "at", note: "seconds >= 0, finite" },
    ArgNote { path: &["kb916", "light", "script", "play"], arg: "fps", note: "1..=30; 30 is the verified cmd-8 ceiling, higher refused" },
    ArgNote { path: &["runtime", "foreground"], arg: "config", note: "foreground profiles JSON (docs/foreground-profiles.md); composition/script refs resolve relative to the config file" },

];

fn arg_note(path: &[String], arg_id: &str) -> Option<&'static str> {
    let segs: Vec<&str> = path.iter().map(String::as_str).collect();
    ARG_NOTES
        .iter()
        .find(|n| n.arg == arg_id && n.path == segs.as_slice())
        .map(|n| n.note)
}

// ── JSON type inference from the clap value parser ────────────────────

/// Map the parser's value type onto a JSON Schema type name. Falls back
/// to "string" for custom parsers (all current custom formats — colours,
/// keycodes, times — are strings).
fn json_type(parser: &clap::builder::ValueParser) -> &'static str {
    let id = parser.type_id();
    macro_rules! chk {
        ($t:ty, $n:expr) => {
            if id == clap::builder::ValueParser::from(value_parser!($t)).type_id() {
                return $n;
            }
        };
    }
    chk!(bool, "boolean");
    chk!(u8, "integer");
    chk!(u16, "integer");
    chk!(u32, "integer");
    chk!(u64, "integer");
    chk!(usize, "integer");
    chk!(i8, "integer");
    chk!(i16, "integer");
    chk!(i32, "integer");
    chk!(i64, "integer");
    chk!(isize, "integer");
    chk!(f32, "number");
    chk!(f64, "number");
    "string"
}

fn takes_value(arg: &Arg) -> bool {
    matches!(arg.get_action(), ArgAction::Set | ArgAction::Append)
}

fn arg_json(path: &[String], arg: &Arg) -> Value {
    let id = arg.get_id().as_str().to_string();
    let mut o = json!({
        "name": id,
        "kind": if arg.is_positional() { "positional" } else if takes_value(arg) { "option" } else { "flag" },
    });
    if let Some(long) = arg.get_long() {
        o["long"] = json!(format!("--{long}"));
    }
    if let Some(short) = arg.get_short() {
        o["short"] = json!(format!("-{short}"));
    }
    if let Some(names) = arg.get_value_names() {
        let names: Vec<String> = names.iter().map(|s| s.to_string()).collect();
        if !names.is_empty() {
            o["value_name"] = json!(names);
        }
    }
    if let Some(help) = arg.get_help() {
        o["description"] = json!(help.to_string());
    } else if let Some(help) = arg.get_long_help() {
        o["description"] = json!(help.to_string());
    }
    if arg.is_required_set() {
        o["required"] = json!(true);
    } else if arg.is_positional()
        && arg.get_default_values().is_empty()
        && arg.get_num_args().is_some_and(|r| r.min_values() >= 1)
    {
        // Positional value args are required unless they have a default.
        o["required"] = json!(true);
    }
    if arg.is_global_set() {
        o["global"] = json!(true);
    }
    if takes_value(arg) {
        o["type"] = json!(json_type(arg.get_value_parser()));
        if let Some(values) = arg.get_value_parser().possible_values() {
            let vals: Vec<Value> = values
                .map(|v| {
                    let mut e = json!({ "value": v.get_name() });
                    if let Some(h) = v.get_help() {
                        e["description"] = json!(h.to_string());
                    }
                    e
                })
                .collect();
            if !vals.is_empty() {
                o["enum"] = json!(vals);
            }
        }
    } else {
        o["type"] = json!("boolean");
    }
    if let Some(defaults) = arg.get_default_values().first() {
        o["default"] = json!(defaults.to_string_lossy());
    }
    if let Some(note) = arg_note(path, &id) {
        o["note"] = json!(note);
    }
    o
}

/// Build the schema document for one command path. `None` when the path
/// does not resolve to an executable (leaf) command.
pub(crate) fn command_schema(path: &[String]) -> Option<Value> {
    let cmd = find_command(path)?;
    let joined = path.join(" ");
    let writes = cmd
        .get_arguments()
        .any(|a| a.get_long() == Some("yes") || a.get_id().as_str() == "yes");
    let about = cmd
        .get_long_about()
        .or_else(|| cmd.get_about())
        .map(|s| s.to_string())
        .unwrap_or_default();
    let args: Vec<Value> = cmd.get_arguments().map(|a| arg_json(path, a)).collect();
    let mut doc = json!({
        "schema_version": 1,
        "kind": "omg.command",
        "command": joined,
        "description": about,
        "writes": writes,
        "state_write": is_state_write_path(path),
        "requires_yes": writes,
        "device": device_family(path),
        "args": args,
        "output": {
            "json": true,
            "description": output_note(path).unwrap_or("JSON object; see `omg <command> --json`"),
        },
        "exit_codes": { "0": "ok", "1": "error", "2": "no device", "3": "unsupported" },
    });
    if has_native_dry_run(path) {
        doc["dry_run"] =
            json!("native --dry-run prints the planned changes without sending anything");
    } else if writes || is_state_write_path(path) {
        doc["dry_run"] =
            json!("global --dry-run previews the invocation; nothing is sent or written");
    }
    Some(doc)
}

/// `omg cli-schema` with no path: index of every command.
pub(crate) fn schema_index() -> Value {
    let commands: Vec<Value> = command_paths()
        .iter()
        .map(|p| {
            json!({
                "command": p.join(" "),
                "writes": is_write_path(p),
                "state_write": is_state_write_path(p),
                "device": device_family(p),
            })
        })
        .collect();
    json!({ "schema_version": 1, "kind": "omg.schema.index", "commands": commands })
}

/// `true` when the path resolves to a command *group* (has subcommands)
/// rather than an executable leaf or nothing at all.
pub(crate) fn is_group_path(path: &[String]) -> bool {
    fn at(cmd: &Command, path: &[String]) -> bool {
        match path.split_first() {
            None => cmd.get_subcommands().next().is_some(),
            Some((seg, rest)) => cmd.find_subcommand(seg).is_some_and(|sub| at(sub, rest)),
        }
    }
    at(&root_command(), path)
}

/// Suggestions for a mistyped schema path (prefix matches).
pub(crate) fn path_suggestions(path: &[String]) -> Vec<String> {
    command_paths()
        .iter()
        .map(|p| p.join(" "))
        .filter(|c| {
            let want = path.join(" ");
            c.starts_with(&want) || want.starts_with(c)
        })
        .collect()
}

/// MCP-style tool manifest generated from the same clap tree +
/// metadata tables as `cli-schema`, so it cannot drift from the CLI.
/// Read-only tools are marked `readOnlyHint`; device writes are
/// `destructiveHint` and carry the approval contract an MCP host must
/// enforce before invoking them (the CLI itself still refuses writes
/// without `--yes`, and `config apply` additionally needs the dry-run
/// plan hash — the manifest never weakens that).
pub(crate) fn mcp_manifest() -> Value {
    let tools: Vec<Value> = command_paths()
        .iter()
        .map(|p| {
            let doc = command_schema(p).expect("every leaf has a schema");
            let writes = doc["writes"].as_bool().unwrap_or(false);
            let state_write = doc["state_write"].as_bool().unwrap_or(false);
            let mut properties = serde_json::Map::new();
            let mut required: Vec<Value> = Vec::new();
            if let Some(args) = doc["args"].as_array() {
                for a in args {
                    let name = a["name"].as_str().unwrap_or_default().to_string();
                    let mut prop = json!({ "type": a["type"] });
                    if let Some(d) = a.get("description") {
                        prop["description"] = d.clone();
                    }
                    if let Some(e) = a.get("enum") {
                        prop["enum"] = e.clone();
                    }
                    if let Some(n) = a.get("note") {
                        prop["description"] = json!(format!(
                            "{} ({})",
                            prop["description"].as_str().unwrap_or_default(),
                            n.as_str().unwrap_or_default()
                        ));
                    }
                    properties.insert(name.clone(), prop);
                    if a["required"].as_bool().unwrap_or(false) {
                        required.push(json!(name));
                    }
                }
            }
            let approval = if writes {
                "device write: host must obtain explicit user approval, then pass --yes; config apply also requires --approve <plan_hash> from a dry run"
            } else if state_write {
                "local state write: no device mutation; host approval recommended"
            } else {
                "read-only: no approval required"
            };
            json!({
                "name": format!("omg_{}", p.join("_").replace('-', "_")),
                "command": p.join(" "),
                "description": doc["description"],
                "device": doc["device"],
                "inputSchema": {
                    "type": "object",
                    "properties": properties,
                    "required": required,
                    "additionalProperties": false,
                },
                "output": doc["output"],
                "exit_codes": doc["exit_codes"],
                "annotations": {
                    "readOnlyHint": !writes && !state_write,
                    "destructiveHint": writes,
                    "idempotentHint": !writes && !state_write,
                    "openWorldHint": doc["device"] != "none",
                },
                "approval": approval,
            })
        })
        .collect();
    json!({
        "schema_version": 1,
        "kind": "omg.mcp.manifest",
        "server": {
            "name": "oh-my-gravastar",
            "command": "omg",
            "version": env!("CARGO_PKG_VERSION"),
            "note": "Generated by `omg mcp-manifest` from cli-schema; do not hand-edit. Invoke tools as `omg <command> --json <args>`. Writes still require --yes (and config apply --approve <plan_hash>) at the CLI layer.",
        },
        "tools": tools,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_command_has_a_schema() {
        let paths = command_paths();
        assert!(
            paths.len() > 50,
            "expected many commands, got {}",
            paths.len()
        );
        for p in &paths {
            let doc = command_schema(p).unwrap_or_else(|| panic!("no schema for {}", p.join(" ")));
            assert_eq!(doc["command"], p.join(" "));
            assert!(doc["args"].is_array());
            // writes flag must agree with the presence of --yes.
            let cmd = find_command(p).unwrap();
            let has_yes = cmd
                .get_arguments()
                .any(|a| a.get_long() == Some("yes") || a.get_id().as_str() == "yes");
            assert_eq!(doc["writes"].as_bool().unwrap(), has_yes, "{}", p.join(" "));
        }
    }

    #[test]
    fn schema_doc_shape() {
        let doc = command_schema(&["kb916".into(), "set".into(), "key".into()]).unwrap();
        assert_eq!(doc["writes"], true);
        assert_eq!(doc["device"], "khub916");
        let args = doc["args"].as_array().unwrap();
        assert!(args.iter().any(|a| a["long"] == "--yes"));
        assert!(args
            .iter()
            .any(|a| a["name"] == "index" && a["kind"] == "positional"));
        assert!(args
            .iter()
            .any(|a| a["name"] == "layer" && a["type"] == "integer"));
        // global flags are inherited and marked.
        assert!(args
            .iter()
            .any(|a| a["long"] == "--json" && a["global"] == true));
        assert!(args
            .iter()
            .any(|a| a["long"] == "--dry-run" && a["global"] == true));
    }

    #[test]
    fn enums_and_types_surface() {
        let doc = command_schema(&["mouse".into(), "set".into(), "motion-sync".into()])
            .expect("mouse set motion-sync");
        let args = doc["args"].as_array().unwrap();
        let on = args.iter().find(|a| a["name"] == "on").unwrap();
        let vals: Vec<&str> = on["enum"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e["value"].as_str().unwrap())
            .collect();
        assert_eq!(vals, ["on", "off"]);
        assert_eq!(on["type"], "string");
        assert_eq!(doc["writes"], true);
    }

    #[test]
    fn read_commands_are_not_writes() {
        for p in [
            vec!["kb916".to_string(), "info".to_string()],
            vec!["mouse".to_string(), "battery".to_string()],
            vec!["devices".to_string()],
            vec!["profile".to_string(), "export".to_string()],
        ] {
            assert!(!is_write_path(&p), "{}", p.join(" "));
        }
        assert!(is_write_path(&[
            "kb".to_string(),
            "keys".to_string(),
            "set".to_string()
        ]));
        assert!(is_write_path(&[
            "profile".to_string(),
            "import".to_string()
        ]));
        assert!(has_native_dry_run(&[
            "profile".to_string(),
            "import".to_string()
        ]));
        assert!(!has_native_dry_run(&[
            "kb".to_string(),
            "keys".to_string(),
            "set".to_string()
        ]));
    }

    #[test]
    fn every_arg_note_resolves() {
        for n in ARG_NOTES {
            let cmd = find_command(&n.path.iter().map(|s| s.to_string()).collect::<Vec<_>>())
                .unwrap_or_else(|| panic!("no command for {:?}", n.path));
            assert!(
                cmd.get_arguments().any(|a| a.get_id().as_str() == n.arg),
                "arg {} not found on {}",
                n.arg,
                n.path.join(" ")
            );
        }
        for (p, _) in OUTPUT_NOTES {
            assert!(
                find_command(&p.iter().map(|s| s.to_string()).collect::<Vec<_>>()).is_some(),
                "output note path {} does not resolve",
                p.join(" ")
            );
        }
    }

    #[test]
    fn every_leaf_has_family_and_output_note() {
        for p in command_paths() {
            assert!(
                !p.iter().any(|seg| seg == "help"),
                "help pseudo-command leaked: {}",
                p.join(" ")
            );
            assert_ne!(
                device_family(&p),
                "unknown",
                "no device family for {}",
                p.join(" ")
            );
            assert!(
                output_note(&p).is_some(),
                "no output note for {}",
                p.join(" ")
            );
            let doc = command_schema(&p).unwrap();
            assert_ne!(doc["device"], "unknown", "{}", p.join(" "));
            assert!(
                !doc["output"]["description"]
                    .as_str()
                    .unwrap()
                    .starts_with("JSON object; see"),
                "generic output fallback for {}",
                p.join(" ")
            );
        }
    }

    #[test]
    fn dry_run_classification_covers_state_writes() {
        let p = |s: &str| s.split(' ').map(str::to_string).collect::<Vec<_>>();
        for cmd in [
            "profile export",
            "plan create",
            "plan validate",
            "runtime stop",
            "runtime status",
        ] {
            assert!(is_state_write_path(&p(cmd)), "{cmd}");
            assert!(is_mutating_path(&p(cmd)), "{cmd}");
            assert!(!has_native_dry_run(&p(cmd)), "{cmd}");
        }
        for cmd in [
            "config apply",
            "config rollback",
            "plan apply",
            "plan rollback",
        ] {
            assert!(has_native_dry_run(&p(cmd)), "{cmd}");
        }
        assert!(!is_mutating_path(&p("diagnose")));
        assert!(!is_mutating_path(&p("devices")));
    }

    #[test]
    fn index_lists_all() {
        let idx = schema_index();
        let cmds = idx["commands"].as_array().unwrap();
        assert_eq!(cmds.len(), command_paths().len());
        assert!(cmds.iter().any(|c| c["command"] == "kb916 set key"));
    }

    #[test]
    fn mcp_manifest_matches_committed_copy() {
        // docs/mcp-manifest.json is generated, never hand-edited:
        // regenerate with `omg mcp-manifest > docs/mcp-manifest.json`.
        let committed: Value =
            serde_json::from_str(include_str!("../../../docs/mcp-manifest.json"))
                .expect("docs/mcp-manifest.json parses");
        assert_eq!(committed, mcp_manifest());
        let tools = committed["tools"].as_array().unwrap();
        assert_eq!(tools.len(), command_paths().len());
        for t in tools {
            let read_only = t["annotations"]["readOnlyHint"].as_bool().unwrap();
            if read_only {
                assert_eq!(t["annotations"]["destructiveHint"], false);
            }
        }
    }
}
