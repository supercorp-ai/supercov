<?php

namespace Fixture;

final class Children extends \Lazy\Unlisted
{
    public function above(): int
    {
        return 2;
    }

    public function mine(): int
    {
        return 1;
    }

    protected function inside(): int
    {
        return 1;
    }
}
