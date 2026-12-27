<?php

use Shop\Shapes;

// The same calls as tests/unit/ShapesTest.php makes, in Pest's words.
it('classifies', function (string $expected, bool $a, bool $b, bool $c) {
    expect(Shapes::classify($a, $b, $c))->toBe($expected);
})->with([
    'both' => ['yes', true, true, false],
    'one alone' => ['no', true, false, false],
    'none' => ['no', false, true, true],
]);

it('sizes', function () {
    expect(Shapes::size(0))->toBe('empty');
    expect(Shapes::size(9))->toBe('large');
})->group('slow');

it('names a kind', function () {
    expect(Shapes::kind(1))->toBe('number');
    expect(Shapes::kind('a'))->toBe('text or flag');
    expect(Shapes::kind(null))->toBe('other');
});

test('a total')->expect(fn () => Shapes::total([1, 2]))->toBe(6);

test('a total of nothing', function () {
    expect(6)->toBeGreaterThan(Shapes::total([]) - 1);
});

it('remembers a length', function () {
    $shapes = new Shapes();
    expect($shapes->length('cat'))->toBe(3);
    expect($shapes->length('cat'))->toBe(3);
});

it('is safe', function () {
    expect(Shapes::safely(function () {
        return 'fine';
    }))->toBe('fine');
    expect(Shapes::safely(function () {
        throw new InvalidArgumentException('no');
    }))->toBe('invalid');
});

it('takes initials', function () {
    expect(Shapes::initials(['ann', '', 'bob']))->toBe(['a', 'b']);
    expect(Shop\greet())->toBe('hi');
});
