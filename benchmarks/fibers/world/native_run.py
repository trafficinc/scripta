#!/usr/bin/env python3
"""Ordinary-layout fiber gate with matching direct and frozen external controls."""
import argparse
from datetime import datetime, timezone
import json
import os
from pathlib import Path
import statistics
import subprocess

from control import FIXTURES, public_measure
from run import CASES, YIELDS, BORROWED, digest


def validate(row, mode, case):
    f = FIXTURES[case]
    total = f["iterations"]*56
    borrowed = mode == "fiber" and case in BORROWED
    owned = mode == "fiber" and not borrowed
    transfers = 4*(f["yields"]+1)*total if owned else 0
    if (row.get("protocol") != "native_world_v1" or row.get("mode") != mode
            or row.get("case") != case or row.get("source") != f["source"]
            or row.get("expected") != f["expected"] or row.get("iterations") != f["iterations"]
            or row.get("yields_per_task") != f["yields"] or row.get("transfers") != transfers
            or row.get("borrowed") != (total if borrowed else 0)
            or row.get("owned") != (total if owned else 0)
            or row.get("emitted_bytes") != (1000*total if case in ("output","output_hints") else 0)
            or len(row.get("observations_ns", [])) != 51
            or any(type(n) is not int or n <= 0 for n in row["observations_ns"])):
        raise ValueError("invalid ordinary-layout task accounting or observations")
    row["median_ns_per_task"] = statistics.median(row["observations_ns"])/f["iterations"]
    return row


def native(worker, mode, case):
    result = subprocess.run([str(worker),mode,case],check=True,capture_output=True,text=True,timeout=120)
    rows = [line.removeprefix("NATIVE_WORLD_BENCH ") for line in result.stdout.splitlines() if line.startswith("NATIVE_WORLD_BENCH ")]
    if len(rows) != 1:
        raise ValueError("missing or repeated native worker marker")
    row = json.loads(rows[0])
    if mode != "setup":
        return validate(row,mode,case)
    if (row.get("protocol") != "native_world_setup_v1" or row.get("iterations") != 8
            or len(row.get("observations_ns",[])) != 51
            or any(type(n) is not int or n <= 0 for n in row["observations_ns"])):
        raise ValueError("invalid stack setup measurement")
    row["median_ns_per_stack"] = statistics.median(row["observations_ns"])/8
    return row


def review(rows, setup):
    cases = []
    for case in CASES:
        group = [r["values"] for r in rows if r["case"] == case]
        if not group:
            raise ValueError("missing synchronous gate case")
        pairs = (("fiber","direct"),("fiber","public_a"),("direct","public_a"),("public_b","public_a"))
        item = {"case":case,"comparisons":{}}
        for a,b in pairs:
            ratios = [r[a]["median_ns_per_task"]/r[b]["median_ns_per_task"] for r in group]
            item["comparisons"][a+"_to_"+b] = {"round_ratios":ratios,"median_ratio":statistics.median(ratios),
                                                   "any_round_over_5_percent":any(r>1.05 for r in ratios)}
        item["over_threshold"] = any(item["comparisons"][name]["median_ratio"]>1.05 for name in
                                     ("fiber_to_direct","fiber_to_public_a","direct_to_public_a"))
        cases.append(item)
    setup_ns = statistics.median(r["median_ns_per_stack"] for r in setup)
    return {"execution_threshold_percent":5,"stack_setup_budget_us":10,
            "setup_median_ns_per_stack":setup_ns,"cases":cases,
            "decision":"STOP_FOR_REVIEW" if setup_ns>10_000 or any(r["over_threshold"] for r in cases)
            else "WITHIN_PROVISIONAL_THRESHOLD"}


def verify_preparation(directory):
    receipt = json.loads((directory/"prepared.json").read_text())
    for name,row in receipt["runtime"].items():
        if digest(directory/name) != row["copy_sha256"]:
            raise ValueError("copied runtime changed after preparation")
    for name,row in receipt["probe"].items():
        if digest(directory/"probe"/name) != row["copy_sha256"]:
            raise ValueError("copied prototype changed after preparation")
    return receipt


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--worker",type=Path,required=True)
    parser.add_argument("--worker-receipt",type=Path,required=True)
    parser.add_argument("--prepared",type=Path,required=True)
    parser.add_argument("--control",type=Path,required=True)
    parser.add_argument("--control-receipt",type=Path,required=True)
    parser.add_argument("--output",type=Path,required=True)
    parser.add_argument("--rounds",type=int,default=9)
    args = parser.parse_args()
    if not 5<=args.rounds<=100: parser.error("use 5..100 rounds")
    workers = {}
    for key,path,receipt in (("worker",args.worker,args.worker_receipt),("control",args.control,args.control_receipt)):
        sha = digest(path)
        if sha != json.loads(receipt.read_text())["worker"]["sha256"]: raise ValueError("worker differs from build receipt")
        workers[key] = {"path":str(path.resolve()),"sha256":sha}
    prepared = verify_preparation(args.prepared)
    report = {"stage":"ordinary_layout_core_fiber_gate","utc":datetime.now(timezone.utc).isoformat(),
              "revision":subprocess.check_output(["git","rev-parse","HEAD"],text=True).strip(),
              "rustc":subprocess.check_output(["rustc","-vV"],text=True),"workers":workers,
              "driver_sha256":digest(Path(__file__)),"prepared":prepared,"measurements":[],"setup":[],"complete":False,
              "scope":["ordinary library layout; matching direct/session/callback preparation; fixed2MiB host thread",
                       "same frozen external control repeated A/A; original failed test-layout reports retained",
                       "handle create/start/resume/release and policy checks inside timing; bounded preparation outside",
                       "script-visible handle/event envelopes and persistent scaling/RSS not timed; no scheduler or I/O"]}
    with args.output.open("x") as output:
        try:
            for trial in range(args.rounds):
                cases = list(CASES)+list(YIELDS)
                if trial%2: cases.reverse()
                for index,case in enumerate(cases):
                    modes = ["direct","fiber","public_a","public_b"]
                    offset = (trial+index)%4; modes = modes[offset:]+modes[:offset]
                    if (trial+index)%2: modes.reverse()
                    values = {mode:public_measure(args.control.resolve(),case,"thread") if mode.startswith("public_")
                              else native(args.worker.resolve(),mode,case) for mode in modes}
                    layouts = {(r["runtime_bytes"],r["runtime_alignment"]) for r in values.values()}
                    if len(layouts)!=1: raise ValueError("runtime layouts differ from frozen public control")
                    row = {"round":trial+1,"case":case,"order":modes,"values":values}
                    if case in YIELDS:
                        row["extra_ns_per_yield"] = (values["fiber"]["median_ns_per_task"]-values["direct"]["median_ns_per_task"])/YIELDS[case]
                    report["measurements"].append(row)
                    print(f"round {trial+1} {case}: fiber {(values['fiber']['median_ns_per_task']/values['direct']['median_ns_per_task']-1)*100:+.2f}%",flush=True)
                report["setup"].append(native(args.worker.resolve(),"setup","startup"))
            report["review"] = review(report["measurements"],report["setup"])
            report["complete"] = True
        finally:
            json.dump(report,output,indent=2);output.write("\n")
    print(report["review"]["decision"])


if __name__ == "__main__": main()
