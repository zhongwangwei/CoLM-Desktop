# Executed by the existing SSH transport; no server-side installation or imports beyond stdlib.
import json
import os
import re
import stat
import sys
import time

given, action, snapshot, token = sys.argv[1:5]
if not given.startswith('/') or given == '/' or any(p in ('.', '..', '') for p in given.split('/')[1:]):
    raise ValueError('unsafe engine resource root')
# Symlinks above the root are normal on servers ($HOME, /scratch, /data); resolve them once and only refuse
# symlinks inside the root, where they could widen what cleanup removes.
if action == 'acquire':
    os.makedirs(given, exist_ok=True)
root = os.path.realpath(given)


def safe(path):
    if path == given or path.startswith(given + '/'):
        path = root + path[len(given):]
    if not path.startswith('/') or any(p in ('.', '..', '') for p in path.split('/')[1:]):
        raise ValueError('unsafe engine resource path')
    if path != root and not path.startswith(root + '/'):
        raise ValueError('path is outside the engine resource root: ' + path)
    current = root
    for part in path[len(root):].split('/')[1:]:
        current = current + '/' + part
        if os.path.lexists(current) and stat.S_ISLNK(os.lstat(current).st_mode):
            raise ValueError('symbolic links are not allowed: ' + current)
    return path


lock = safe(root + '/.engine-lifecycle-lock')
leases_dir = safe(root + '/.engine-leases')


def leases():
    """Submissions in progress, or interrupted before they could remove their record."""
    if not os.path.isdir(leases_dir):
        return []
    now = time.time()
    out = []
    for name in sorted(os.listdir(leases_dir)):
        path = safe(leases_dir + '/' + name)
        out.append({'id': name, 'age_s': int(now - os.lstat(path).st_mtime)})
    return out


def lease_text(items):
    return ', '.join('%s (%d min)' % (item['id'][:12], item['age_s'] // 60) for item in items)


if action == 'acquire':
    os.mkdir(lock)
    with open(lock + '/owner', 'x') as out:
        out.write(token)
    active = leases()
    if active:
        os.unlink(lock + '/owner')
        os.rmdir(lock)
        raise ValueError('submissions are in progress or were interrupted: ' + lease_text(active))
    print('{}')
    sys.exit(0)
if action in ('release', 'clean'):
    safe(lock + '/owner')
    with open(lock + '/owner') as source:
        if source.read() != token:
            raise ValueError('engine lifecycle lock ownership changed')
if action == 'release':
    os.unlink(lock + '/owner')
    os.rmdir(lock)
    print('{}')
    sys.exit(0)
if action == 'recover':
    # Human-confirmed: drop submission records and a cleanup lock left behind longer than `token` seconds.
    max_age = int(token)
    if max_age < 600:
        raise ValueError('refusing to recover records younger than 10 minutes')
    removed, kept = [], []
    for item in leases():
        if item['age_s'] >= max_age:
            os.unlink(safe(leases_dir + '/' + item['id']))
            removed.append(item['id'])
        else:
            kept.append(item['id'])
    lock_removed = False
    if os.path.isdir(lock) and time.time() - os.lstat(lock).st_mtime >= max_age:
        for name in os.listdir(lock):
            os.unlink(safe(lock + '/' + name))
        os.rmdir(lock)
        lock_removed = True
    print(json.dumps({'removed_leases': removed, 'kept_leases': kept, 'removed_lock': lock_removed}))
    sys.exit(0)
if action not in ('list', 'clean'):
    raise ValueError('unknown engine resource operation')
if action == 'clean' and not re.fullmatch('[0-9a-f]{16}', snapshot):
    raise ValueError('invalid engine snapshot')


def legacy_openbench(name, text):
    # Before submit_plain wrote "none", only these four remote_bench jobs lacked a snapshot.
    job = re.fullmatch(r'bench-(uv|python|openbench|run)-[0-9]+-[0-9]+', name)
    if not job or re.search(r'# colm-|\bengine/|\b(?:colm-cli|colm-rs|mksrfdata-rs|mkinidata-rs)\b', text):
        return False
    base = given.replace("'", r"'\''")
    header, _, body = text.partition("\n(\nset -e\n")
    body, _, receipt = body.rpartition("\n\n)\n")
    # Only generated scheduler directives/log redirection may precede the job directory.
    directory = re.escape(base + '/jobs/' + name)
    if not re.fullmatch(r"#!/bin/bash\n(?:#(?:SBATCH|PBS|BSUB) [^\n]*\n)*(?:exec >> '%s/log' 2>&1\n)?cd '%s'(?: \|\| exit 1)?"
                        % (directory, directory), header):
        return False
    if receipt not in ('echo $? > exit_code\n',
                       'COLM_JOB_EXIT_CODE=$?\n[ ! -d exit_code ] || exit 1\n'
                       'COLM_RECEIPT=$(mktemp ./exit_code.XXXXXX) || exit 1\n'
                       'echo "$COLM_JOB_EXIT_CODE" > "$COLM_RECEIPT" && mv -f "$COLM_RECEIPT" exit_code || exit 1\n'
                       'exit "$COLM_JOB_EXIT_CODE"\n',
                       'COLM_JOB_EXIT_CODE=$?\necho "$COLM_JOB_EXIT_CODE" > exit_code || exit 1\nexit "$COLM_JOB_EXIT_CODE"\n'):
        return False
    ob = base + '/openbench'
    if job[1] == 'uv':
        return (body.startswith("mkdir -p '%s/tools'\ncd '%s/tools'\n" % (ob, ob))
                and '\necho "下载 https://github.com/astral-sh/uv/releases/download/' in body
                and '\nchmod 755 uv\n' in body and body.endswith(' 装好了"'))
    if job[1] == 'python':
        return re.fullmatch(r"(?:export UV_[A-Z_]+='[^'\n]+'\n){6}'%s/tools/uv' venv --python 3\.[0-9]+ "
                            r"--python-preference only-managed --allow-existing '%s/env'"
                            % (re.escape(ob), re.escape(ob)), body)
    if job[1] == 'openbench':
        return (body.startswith("test -x '%s/env/bin/python' || " % ob)
                and "\n'%s/tools/uv' pip install --python '%s/env/bin/python' " % (ob, ob) in body
                and (body.endswith('\nCOLM_BENCH_PREFETCH') or ' pip install --python ' in body.splitlines()[-1]))
    exe = re.escape("'%s/env/bin/openbench'" % ob)
    return (body.startswith("export OPENBENCH_HOME='%s/home'\n" % ob)
            and re.search(r"^cd '%s/projects/[A-Za-z0-9_-]+(?:/runs/%s)?'(?: \|\| .*)?$" % (re.escape(ob), name), body, re.M)
            and re.search(r"\n%s check openbench\.yaml\necho 'openbench run openbench\.yaml( --cores [0-9]+|)'\n%s run openbench\.yaml\1\Z"
                          % (exe, exe), body))


blockers = []
active_leases = leases()
if active_leases:
    blockers.append('Submissions in progress or interrupted: ' + lease_text(active_leases))
if action == 'list' and os.path.isdir(lock):
    blockers.append('Engine cleanup in progress or interrupted (lock since %d min)' % (int(time.time() - os.lstat(lock).st_mtime) // 60))
references = {}
study_roots = set()
jobs = safe(root + '/jobs')
if os.path.exists(jobs):
    for name in os.listdir(jobs):
        try:
            script = safe(jobs + '/' + name + '/script.sh')
            with open(script) as source:
                text = source.read(2 * 1024 * 1024 + 1)
            if len(text) > 2 * 1024 * 1024:
                raise ValueError('job script is too large to verify')
            matches = re.findall(r'^# colm-engine-snapshot:(.*)$', text, re.M)
            if not matches and legacy_openbench(name, text):
                continue
            if len(matches) != 1 or not re.fullmatch(r' (?:none|(?:pre-)?[0-9a-f]{16})', matches[0]):
                raise ValueError('missing or ambiguous engine reference')
            snapshot_id = matches[0].strip()
            if snapshot_id != 'none':
                references.setdefault(snapshot_id, []).append('Referenced by job ' + name)
            study_markers = re.findall(r'^# colm-study-root: (.+)$', text, re.M)
            if len(study_markers) > 1:
                raise ValueError('ambiguous study reference')
            if study_markers:
                study = safe(json.loads(study_markers[0]))
                if os.path.dirname(study) not in (root + '/s', root + '/studies'):
                    raise ValueError('study reference is outside the resource root')
                study_roots.add(study)
        except (OSError, ValueError) as error:
            blockers.append('Cannot verify job ' + name + ': ' + str(error))
# Old studies have no authoritative server-side engine reference. Preserve them all.
for name in ('s', 'studies'):
    directory = safe(root + '/' + name)
    if os.path.exists(directory):
        for child in os.listdir(directory):
            study = safe(directory + '/' + child)
            if study not in study_roots:
                blockers.append('Cannot verify engine reference for existing study: ' + study)
engines = []
directory = safe(root + '/engine')
if os.path.exists(directory):
    for name in sorted(os.listdir(directory)):
        if not re.fullmatch('(?:pre-)?[0-9a-f]{16}', name):
            continue
        reasons = list(blockers) + references.get(name, [])
        if name.startswith('pre-'):
            reasons.append('Prebuilt engine cache is preserved')
        binaries = []
        complete = False
        try:
            target = safe(directory + '/' + name)
            if not os.path.isdir(target):
                raise ValueError('engine snapshot is not a directory')
            for binary in ('colm-cli', 'mksrfdata-rs', 'mkinidata-rs', 'colm-rs'):
                path = safe(target + '/bin/' + binary)
                binaries.append({'name': binary, 'ready': os.path.isfile(path) and os.access(path, os.X_OK)})
            complete = (os.path.isfile(safe(target + '/.upload-complete')) if name.startswith('pre-')
                        else not os.path.exists(safe(target + '/.publishing')))
        except (OSError, ValueError) as error:
            reasons.append(str(error))
        engines.append({'id': name, 'ready': complete and len(binaries) == 4 and all(b['ready'] for b in binaries),
                        'binaries': binaries, 'protected_reasons': reasons, 'can_clean': not reasons})
if action == 'clean':
    item = next((item for item in engines if item['id'] == snapshot), None)
    if item is None or not item['can_clean']:
        print(json.dumps({'refused': item['protected_reasons'] if item else ['snapshot not found']}))
        sys.exit(0)
    target = safe(directory + '/' + snapshot)
    # Source archives may carry direct relative links to regular files in the same snapshot.
    def walk_error(error):
        raise error
    for current, dirs, files in os.walk(target, onerror=walk_error, followlinks=False):
        for name in dirs + files:
            path = current + '/' + name
            if path.startswith(target + '/src/') and os.path.islink(path):
                link = os.readlink(path)
                resolved = os.path.normpath(os.path.join(current, link))
                if (not os.path.isabs(link) and resolved.startswith(target + '/src/')
                        and os.path.isfile(safe(resolved)) and os.path.samefile(path, resolved)):
                    continue
            safe(path)
    import shutil
    shutil.rmtree(target)
    print(json.dumps({'removed': snapshot}))
else:
    print(json.dumps({'engines': engines, 'cleanup_blockers': blockers, 'leases': active_leases}))
