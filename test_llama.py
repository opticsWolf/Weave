import inspect
import sys
import traceback

try:
    import llama_cpp
    print(inspect.signature(llama_cpp.Llama.__init__))
except Exception as e:
    traceback.print_exc()
