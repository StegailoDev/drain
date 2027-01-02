"""damage.py DRAIN ARCHIVE TIMES: whatever is wrong with an archive, drain must say so, or give
the same rows. Never others."""
import concurrent.futures, os, random, subprocess, sys, tempfile

drain, path, times = sys.argv[1], sys.argv[2], int(sys.argv[3])
data = open(path, "rb").read()


def export(name):
    run = subprocess.run([drain, "export", name], capture_output=True)
    return run.returncode, run.stdout, run.stderr


_, whole, _ = export(path)
assert len(whole) > 1000


def damage(seed):
    r = random.Random(seed)
    bad = bytearray(data)
    kind = seed % 5
    at = r.randrange(len(bad))
    if kind == 0:
        bad[at] ^= 1 << r.randrange(8)
    elif kind == 1:
        del bad[at:]
    elif kind == 2:
        del bad[at:at + r.randrange(1, 5000)]
    elif kind == 3:
        other = r.randrange(len(bad))
        bad[at:at + 64] = bad[other:other + 64]
    else:  # The index and the end, where the numbers are.
        at = len(bad) - 1 - r.randrange(min(len(bad), 20000))
        bad[at] = r.randrange(256)
    if bad == data:
        return None
    with tempfile.TemporaryDirectory() as directory:
        name = os.path.join(directory, "bad.drain")
        open(name, "wb").write(bad)
        code, out, err = export(name)
    if code == 0 and out != whole:
        return f"seed {seed}: other rows"
    if code not in (0, 1) or b"panic" in err:
        return f"seed {seed}: exit status {code}, {err[-300:]}"
    return None


with concurrent.futures.ThreadPoolExecutor(8) as pool:
    wrong = [w for w in pool.map(damage, range(times)) if w]
print("\n".join(wrong) or f"{times} damaged archives, all of them found")
sys.exit(bool(wrong))
