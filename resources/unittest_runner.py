
import sys, unittest, json, os, signal, threading, time
parent = int(sys.argv[2])
def monitor():
    deadline = time.monotonic() + 62
    while os.getppid() == parent and time.monotonic() < deadline:
        time.sleep(.3)
    os.killpg(os.getpgrp(), signal.SIGKILL)
threading.Thread(target=monitor,daemon=True).start()
sys.path.insert(0,os.getcwd())
suite=unittest.defaultTestLoader.discover('.')
import inspect
points=[]
class Report(unittest.TextTestResult):
    def note(self,test):
        try:
            method=getattr(test,test._testMethodName)
            points.append([os.path.relpath(inspect.getfile(method)),method.__code__.co_firstlineno])
        except (AttributeError,TypeError,ValueError,OSError):
            pass
    def addFailure(self,test,err):
        if len(points)<5: self.note(test)
        super().addFailure(test,err)
    def addError(self,test,err):
        if len(points)<5: self.note(test)
        super().addError(test,err)
    def addSubTest(self,test,subtest,err):
        if err and len(points)<5: self.note(test)
        super().addSubTest(test,subtest,err)
r=unittest.TextTestRunner(resultclass=Report,stream=open(os.devnull,'w')).run(suite)
with open(sys.argv[1],'x') as f:
    json.dump([r.testsRun,len(r.skipped),points],f)
sys.exit(1 if not r.wasSuccessful() else 2 if r.skipped or r.expectedFailures or not r.testsRun else 0)
