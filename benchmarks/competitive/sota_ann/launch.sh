#!/bin/bash
# Creates the run VMs, starts every group, waits (bounded) for GROUP_DONE, collects JSON and latency sidecars, deletes each VM once collected.
S=${SOTA_SCRATCH:?directory holding bench.tgz and run_group.sh}
OUTD=${SOTA_OUT:?results directory}/raw
NPZD=${SOTA_NPZ:?directory for latency sidecars}
Z=us-central1-a
END=$(date -v+${RUN_MINUTES:-210}M +%s)
LOG=$S/launch.log
echo "start $(date)  end $(date -r $END)" > $LOG
SA=773276685866-compute@developer.gserviceaccount.com
VMS=""
if [ -n "$VMS_ONLY" ]; then VMS="$VMS_ONLY"; else
for host in ic c3d; do
  for g in g1 g2 g3 g4 g5 g6 g8; do VMS="$VMS sota-$host-sift-$g"; done
  for g in g1 g2 g3 g4 g5 g6 g7 g8; do VMS="$VMS sota-$host-glove-$g"; done
done
fi
launch() {
  vm=$1; host=$(echo $vm | cut -d- -f2); ds=$(echo $vm | cut -d- -f3); g=$(echo $vm | cut -d- -f4)
  if [ $host = ic ]; then img=sota-icelake-img; mt=n2-custom-8-16384; hw=linux-x86_64-gcp-n2-icelake-8c-16g
  else img=sota-c3d-img; mt=c3d-highcpu-8; hw=linux-x86_64-gcp-c3d-genoa-8c-16g; fi
  gcloud compute instances describe $vm --zone $Z --format="value(status)" > /dev/null 2>&1 && have=1 || have=0
  for try in 1 2 3; do
    [ $have = 1 ] && break
    if [ $host = ic ]; then gcloud compute instances create $vm --zone $Z --machine-type $mt --min-cpu-platform "Intel Ice Lake" --image $img --boot-disk-type pd-balanced --service-account $SA --scopes cloud-platform >> $LOG.$vm 2>&1 && break
    else gcloud compute instances create $vm --zone $Z --machine-type $mt --image $img --boot-disk-type pd-balanced --service-account $SA --scopes cloud-platform >> $LOG.$vm 2>&1 && break; fi
    sleep 20
  done
  for try in 1 2 3 4 5 6 7 8; do
    gcloud compute scp --tunnel-through-iap --zone $Z $S/bench.tgz $S/run_group.sh $vm:~/ >> $LOG.$vm 2>&1 && \
    gcloud compute ssh $vm --tunnel-through-iap --zone $Z --command "tar xzf ~/bench.tgz -C ~/sota && rm -rf ~/sota-out && HARNESS_COMMIT=$HARNESS_COMMIT ROUNDS=${ROUNDS:-8} nohup bash ~/run_group.sh $ds $g $hw > ~/sota_run.log 2>&1 &" >> $LOG.$vm 2>&1 && { echo "$vm started $(date)" >> $LOG; return; }
    sleep 30
  done
  echo "$vm START_FAILED" >> $LOG
}
for vm in $VMS; do launch $vm & sleep 2; done
wait
total=$(echo $VMS | wc -w)
while [ $(date +%s) -lt $END ]; do
  n=0
  for vm in $VMS; do
    if [ -f $OUTD/$vm/.done ]; then n=$((n+1)); continue; fi
    st=$(gcloud compute ssh $vm --tunnel-through-iap --zone $Z --command 'tail -c 400 ~/sota_run.log | tr "\n" " "' 2>/dev/null | tail -c 400)
    if echo "$st" | grep -q GROUP_DONE; then
      mkdir -p $OUTD/$vm $NPZD/$vm
      gcloud compute ssh $vm --tunnel-through-iap --zone $Z --command 'cd ~ && tar czf - sota_run.log sota-out 2>/dev/null' 2>/dev/null | tar xzf - -C $NPZD/$vm 2>>$LOG
      find $NPZD/$vm -name '*.json' -exec cp {} $OUTD/$vm/ \;
      cp $NPZD/$vm/sota_run.log $OUTD/$vm/ 2>/dev/null
      if [ -n "$(find $OUTD/$vm -name 'heavy-ann-*.json' | head -1)" ]; then echo "$vm collected $(date)" >> $LOG; else echo "$vm finished without a result file (see raw/$vm/sota_run.log) $(date)" >> $LOG; fi
      touch $OUTD/$vm/.done; n=$((n+1))
      gcloud compute instances delete $vm --zone $Z --quiet >> $LOG 2>&1
    fi
  done
  echo "poll $(date +%T) done=$n/$total" >> $LOG
  [ $n -ge $total ] && break
  sleep 300
done
echo "FINISHED $(date) done=$n/$total" >> $LOG
