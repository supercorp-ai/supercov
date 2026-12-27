<?php

namespace Fixture;

class Ignored
{
    /** @infection-ignore-all */
    public function whole(int $a): int
    {
        return $a + 1;
    }

    // @infection-ignore Plus, IncrementInteger
    public function some(int $a): int
    {
        return $a + 1;
    }

    public function lines(int $a): int
    {
        // @infection-ignore-all
        $a = $a + 1;
        /* @infection-ignore Plus */
        $a = $a + 1;
        # @infection-ignore-every Plus
        $a = $a + 1;
        // @infection-ignore
        $a = $a + 1;
        /*
         * @infection-ignore Minus,Plus
         */
        $a = $a + 1;

        return $a /* @infection-ignore Multiplication */ * 2;
    }
}
