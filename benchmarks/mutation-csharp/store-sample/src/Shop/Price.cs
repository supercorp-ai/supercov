namespace Shop;

public static class Price
{
    static readonly int Rate = 1 + 1 + 1 + 1 + 1 + 1 + 1 + 1 + 1 + 1 + 1 + 1;
    public static int Annual(int n) => n * Rate;
}
