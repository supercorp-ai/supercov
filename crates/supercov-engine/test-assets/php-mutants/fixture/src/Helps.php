<?php

namespace Fixture;

trait Helps
{
    public function helped(): int
    {
        return 4;
    }

    protected function helpedInside(): int
    {
        return $this->needed() + 1;
    }

    abstract protected function needed(): int;
}
