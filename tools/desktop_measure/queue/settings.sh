# settings.sh: the limits. A variable set before a command wins.
: "${QUEUE_SECOND_BUILD_GB:=24}"  # a second build starts beside the first only while this much memory is free, in GB
: "${CARGO_BUILD_JOBS:=16}"       # jobs of one cargo build (32 threads; two builds fill them). Overrides `jobs = 4` in the checkout
: "${QUEUE_MIN_DISK_GB:=150}"     # builds stop starting when D: has less than this free
export QUEUE_SECOND_BUILD_GB CARGO_BUILD_JOBS QUEUE_MIN_DISK_GB
