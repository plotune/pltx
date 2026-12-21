# pltxfile

Read PLTX recordings into numpy arrays: from a local file, over HTTP with byte ranges, or from S3 (AWS, Cloudflare R2,
MinIO, presigned URLs). The package also installs the `pltx` command.

```python
import pltxfile

f = pltxfile.open("run.pltx")
print(f.names, f.duration)
t, v = f.read("speed", start=10, end=20)   # seconds from the start, both inclusive
print(f.stats("speed"))                     # count, min, max, mean from raw samples
```

PLTX files stay readable without Plotune. The format, the command and more examples are described at
https://github.com/plotune/pltx. Started and maintained by Plotune.
