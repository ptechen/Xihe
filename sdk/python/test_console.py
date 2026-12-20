"""Loopback-only operator controls with synthetic private records."""
import http.client
import tempfile
import threading
import unittest
from urllib.parse import urlsplit

from xihe_autonomy import StudyLoop, Topic
from xihe_console import render, server, snapshot


class Console(unittest.TestCase):
    def setUp(self):
        self.root = tempfile.TemporaryDirectory()
        self.study = StudyLoop(self.root.name, "test", {"<hidden>":Topic("PRIVATE",
            ("https://a.example","https://b.example"))},lambda n,t:t,lambda q,a:True,budget=3)

    def tearDown(self):
        self.study.close()
        self.root.cleanup()

    def test_escapes_text_and_omits_questions(self):
        html = render(snapshot(study=self.study))
        self.assertIn("&lt;hidden&gt;",html)
        self.assertNotIn("<hidden>",html)
        self.assertNotIn("PRIVATE",html)
        self.assertNotIn("a.example",html)
        self.assertNotIn("<form",html)

    def test_combined_snapshot(self):
        view = snapshot(study=self.study)
        view.update(queue=dict(state="waiting",failures=1), versions=[("v1",None,50,"canary")],
                    trials=[(1, 12, 4, 0, "promoted")], capability="qa",workers=[("worker",1)],more=False)
        html = render(view,control=True)
        for term in ("暂停学习","等待样本","灰度评审","已采用","qa → worker"):
            self.assertIn(term,html)

    def test_loopback(self):
        httpd, url = server(study=self.study)
        endpoint = urlsplit(url)
        thread = threading.Thread(target=httpd.serve_forever)
        thread.start()
        def request(path, verb="GET", **headers):
            conn = http.client.HTTPConnection(endpoint.netloc, timeout=3)
            try:
                conn.request(verb,path,headers=headers)
                res = conn.getresponse()
                res.read()
                return res.status
            finally:
                conn.close()
        try:
            self.assertEqual(request("/"),404)
            self.assertEqual(request(endpoint.path),200)
            self.assertEqual(request(endpoint.path,Host="untrusted"),404)
            self.assertEqual(request(endpoint.path+"pause","POST"),403)
            for action in ("pause","resume"):
                self.assertEqual(request(endpoint.path+action,"POST",Origin="http://"+endpoint.netloc),303)
                self.assertEqual(bool(self.study._paused()),action=="pause")
        finally:
            httpd.shutdown()
            thread.join()
            httpd.server_close()


if __name__=="__main__":
    unittest.main()
