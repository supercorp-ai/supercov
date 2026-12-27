<?php

namespace Fixture;

abstract class Base implements Told
{
    public function shown(): int
    {
        return 1;
    }

    protected function kept(): int
    {
        return 2;
    }

    private function own(): int
    {
        return 3;
    }

    abstract protected function asked(): int;

    public static function __callStatic($name, $arguments)
    {
        return $name;
    }
}
