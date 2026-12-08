#!/usr/bin/env python3
"""Same-process paired diagnostic. Historical acceptance decisions stay intact."""
import argparse
from datetime import datetime, timezone
import json
from pathlib import Path
import statistics
import subprocess

from control import FIXTURES, public_measure
from native_run import native, verify_preparation
from run import BORROWED, CASES, digest

MODES = ("paired", "paired_reverse", "paired_aa")


def validate(row, mode, case):
    f = FIXTURES[case]
    total = f["iterations"]*56 if mode != "paired_aa" else 0
    borrowed = case in BORROWED
    reverse = mode == "paired_reverse"
    if (mode not in MODES or case not in CASES or row.get("protocol") != "native_paired_v1"
            or row.get("mode") != mode or row.get("case") != case or row.get("source") != f["source"]
            or row.get("expected") != f["expected"] or row.get("iterations") != f["iterations"]
            or row.get("a_kind") != "direct" or row.get("b_kind") != ("direct" if mode == "paired_aa" else "fiber")
            or row.get("initial_first_b") is not reverse or row.get("warmup_pairs") != 5
            or row.get("fiber_tasks") != total or row.get("borrowed") != (total if borrowed else 0)
            or row.get("owned") != (0 if borrowed else total) or row.get("transfers") != (0 if borrowed else 4*total)
            or row.get("emitted_bytes") != (1000*2*56*f["iterations"] if case in ("output","output_hints") else 0)
            or len(row.get("pairs",[])) != 51):
        raise ValueError("invalid paired identity, admission, output or pair count")
    for index,pair in enumerate(row["pairs"]):
        expected_first = "A" if ((index+5)%2 == 0)^reverse else "B"
        if (pair.get("first") != expected_first or any(type(pair.get(key)) is not int or pair[key] <= 0 for key in ("a_ns","b_ns"))):
            raise ValueError("invalid pair order or timing")
    ratios = [p["b_ns"]/p["a_ns"] for p in row["pairs"]]
    row["a_median_ns_per_task"] = statistics.median(p["a_ns"] for p in row["pairs"])/f["iterations"]
    row["b_median_ns_per_task"] = statistics.median(p["b_ns"] for p in row["pairs"])/f["iterations"]
    row["median_paired_ratio"] = statistics.median(ratios)
    row["ratio_of_medians"] = row["b_median_ns_per_task"]/row["a_median_ns_per_task"]
    row["paired_ratios_by_first"] = {first:statistics.median(p["b_ns"]/p["a_ns"] for p in row["pairs"] if p["first"] == first) for first in ("A","B")}
    return row


def measure(worker, mode, case):
    result = subprocess.run([str(worker),mode,case],check=True,capture_output=True,text=True,timeout=120)
    lines = [s.removeprefix("NATIVE_WORLD_BENCH ") for s in result.stdout.splitlines() if s.startswith("NATIVE_WORLD_BENCH ")]
    if len(lines)!=1: raise ValueError("missing or repeated paired marker")
    return validate(json.loads(lines[0]),mode,case)


def summarize(rows):
    result=[]
    for case in CASES:
        group=[r["values"] for r in rows if r["case"]==case]
        if not group:raise ValueError("missing paired diagnostic case")
        item={"case":case,"modes":{}}
        for mode in MODES:
            values=[r[mode] for r in group]
            item["modes"][mode]={
                "round_paired_ratios":[v["median_paired_ratio"] for v in values],
                "median_paired_ratio":statistics.median(v["median_paired_ratio"] for v in values),
                "round_ratios_of_medians":[v["ratio_of_medians"] for v in values],
                "median_ratio_of_medians":statistics.median(v["ratio_of_medians"] for v in values),
                "by_first":{first:statistics.median(v["paired_ratios_by_first"][first] for v in values) for first in ("A","B")},
                "a_to_external":statistics.median(r[mode]["a_median_ns_per_task"]/r["public_a"]["median_ns_per_task"] for r in group),
                "b_to_external":statistics.median(r[mode]["b_median_ns_per_task"]/r["public_a"]["median_ns_per_task"] for r in group)}
        item["external_aa_median_ratio"]=statistics.median(r["public_b"]["median_ns_per_task"]/r["public_a"]["median_ns_per_task"] for r in group)
        result.append(item)
    return result


def main():
    parser=argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--worker",type=Path,required=True)
    parser.add_argument("--worker-receipt",type=Path,required=True)
    parser.add_argument("--prepared",type=Path,required=True)
    parser.add_argument("--control",type=Path,required=True)
    parser.add_argument("--control-receipt",type=Path,required=True)
    parser.add_argument("--output",type=Path,required=True)
    parser.add_argument("--rounds",type=int,default=9)
    args=parser.parse_args()
    if not 5<=args.rounds<=100:parser.error("use 5..100 rounds")
    workers={}
    for name,path,receipt in (("worker",args.worker,args.worker_receipt),("control",args.control,args.control_receipt)):
        sha=digest(path)
        if sha!=json.loads(receipt.read_text())["worker"]["sha256"]:raise ValueError("worker differs from receipt")
        workers[name]={"path":str(path.resolve()),"sha256":sha}
    prepared=verify_preparation(args.prepared)
    report={"stage":"ordinary_same_process_paired_diagnostic","decision":"DIAGNOSTIC_NO_GATE_PROMOTION",
            "utc":datetime.now(timezone.utc).isoformat(),"workers":workers,"prepared":prepared,
            "driver_sha256":digest(Path(__file__)),"revision":subprocess.check_output(["git","rev-parse","HEAD"],text=True).strip(),
            "rustc":subprocess.check_output(["rustc","-vV"],text=True),"measurements":[],"setup":[],"complete":False,
            "scope":["one prepared Runtime/session within each paired process; flag set before each batch timer",
                     "alternating A/B-first order; separate reversed-start process and direct/direct A/A process",
                     "complete invocation and handle lifecycle timed; post-batch ownership checks outside timer",
                     "shared warm interpreter/caches and dynamic callback flag differ from historical isolated-mode workers",
                     "frozen external A/A controls retained; no acceptance promotion or budget change"]}
    with args.output.open("x") as output:
        try:
            for trial in range(args.rounds):
                cases=list(CASES)
                if trial%2:cases.reverse()
                for index,case in enumerate(cases):
                    modes=list(MODES)+["public_a","public_b"]
                    offset=(trial+index)%len(modes);modes=modes[offset:]+modes[:offset]
                    if (trial+index)%2:modes.reverse()
                    values={mode:public_measure(args.control.resolve(),case,"thread") if mode.startswith("public_") else measure(args.worker.resolve(),mode,case) for mode in modes}
                    if len({(v["runtime_bytes"],v["runtime_alignment"]) for v in values.values()})!=1:raise ValueError("ordinary layouts differ")
                    report["measurements"].append({"round":trial+1,"case":case,"order":modes,"values":values})
                    print(f"round {trial+1} {case}: paired {(values['paired']['median_paired_ratio']-1)*100:+.2f}%, reverse {(values['paired_reverse']['median_paired_ratio']-1)*100:+.2f}%, A/A {(values['paired_aa']['median_paired_ratio']-1)*100:+.2f}%",flush=True)
                report["setup"].append(native(args.worker.resolve(),"setup","startup"))
            report["summary"]=summarize(report["measurements"])
            report["setup_median_us"]=statistics.median(v["median_ns_per_stack"] for v in report["setup"])/1000
            report["complete"]=True
        finally:
            json.dump(report,output,indent=2);output.write("\n")


if __name__=="__main__":main()
