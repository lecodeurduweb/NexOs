"""Store integration test against a disposable QEMU FAT32 volume."""
import hashlib
import json
import os
from pathlib import Path
import pty
import re
import secrets
import select
import subprocess
import sys
import tempfile
import time
from test_stage13_web import https_req, http_req, basic_auth

root = Path(__file__).resolve().parents[1]
store = Path(sys.argv[1]).resolve() if len(sys.argv)>1 else root.parent/'app-NexOs/store'
base = 'https://127.0.0.1:18443'
route = '/api/v1/store'
password = secrets.token_hex(14)


def wait_uart(fd,marker):
    log = bytearray()
    deadline = time.monotonic()+25
    while time.monotonic()<deadline:
        if select.select([fd],[],[],0.2)[0]:
            log.extend(os.read(fd,4096))
            if marker in log:
                return bytes(log)
    raise AssertionError('missing UART marker '+repr(marker))


def check(directory, first):
    master,slave = pty.openpty()
    env = dict(os.environ,QEMU_NET='-netdev user,id=net0,hostfwd=tcp:127.0.0.1:18080-:80,hostfwd=tcp:127.0.0.1:18443-:443 -device virtio-net-device,netdev=net0')
    proc = subprocess.Popen([root/'run.sh'], cwd=directory, env=env, stdin=slave,stdout=slave,stderr=slave)
    os.close(slave)
    try:
        boot = wait_uart(master,b"HTTPS TLS 1.3 Admin server listening")
        time.sleep(0.5)
        if first:
            token = re.search(rb'one-time setup token=([0-9a-f]{24})',boot)[1].decode()
            payload = dict(token=token,username='storeadmin',password=password)
            assert https_req(base+'/api/v1/setup','POST',{},json.dumps(payload).encode())[0]==201
        status,result = https_req(base+'/api/login','POST',basic_auth('storeadmin',password))
        assert status==200
        auth = {'Authorization':'Bearer '+json.loads(result)['token']}
        def request(url='',data=None,expected=200):
            code,body = https_req(base+route+url,'GET' if data is None else 'POST',auth,data)
            assert code==expected,(url,code,body[:120])
            return json.loads(body)
        app = json.loads((store/'catalog.json').read_text())['apps'][0]
        key = app['id']
        blob = (store/(key+'.NXF')).read_bytes()
        digest = hashlib.sha256(blob).hexdigest()
        assert digest == app['sha256']
        install = '/install?id='+key+'&sha256='+digest
        if first:
            assert https_req(base+route)[0]==401
            assert http_req('http://127.0.0.1:18080'+route,headers=auth)[0]==403
            assert 'loadStore' in https_req(base+'/store.js')[1]
            assert request()=={}
            request(install,blob[:-1],400)
            request(install.replace(key,'INVALID'),blob,400)
            request(install.replace(digest,'0'*64),blob,400)
            request(install,blob)
            request(install,blob,409)
        assert request()=={key:digest}
        args = '?id='+key+'&previous='+digest
        request('/run'+args,b'',202)
        wait_uart(master,b'operation=system')
        print('QEMU HTTPS + FAT32 + EL0 OK', 'installation' if first else 'reboot',flush=True)
        if not first:
            for item,op in zip(json.loads((store/'catalog.json').read_text())['apps'][1:],
                               ['network','storage','services','tasks','ai/status']):
                payload = (store/(item['id']+'.NXF')).read_bytes()
                request('/install'+args+'&sha256='+item['sha256'],payload)
                digest = item['sha256']
                args = '?id='+key+'&previous='+digest
                assert request()=={key:digest}
                request('/run'+args,b'',202)
                wait_uart(master,b'operation='+op.encode())
                print('Updated and executed',op,flush=True)
            request('/remove'+args,b'')
            assert request()=={}
            print('Uninstall OK')
    finally:
        proc.terminate()
        proc.wait(timeout=10)
        os.close(master)


with tempfile.TemporaryDirectory() as tmp:
    directory = Path(tmp)
    (directory/'build').mkdir()
    (directory/'build/qemu_virt').symlink_to(root/'build/qemu_virt')
    subprocess.run([sys.executable,'-B',root/'scripts/mk_test_disk.py',directory/'build/test_disk.img'],check=True)
    check(directory,True)
    check(directory,False)
