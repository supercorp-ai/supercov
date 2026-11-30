- A job past its time limit no longer waits for the machine to empty before it
  runs again. It now reruns alongside a control run of its tests without the
  mutant, under the same load, and takes its limit from that control. Where
  some jobs take minutes, waiting kept the machine half idle: 89 mutants of one
  such project took 916 s instead of 1182 s, with the same verdicts.
